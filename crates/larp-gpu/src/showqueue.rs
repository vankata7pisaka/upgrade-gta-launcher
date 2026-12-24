//! A queue of its own for what the layer shows between the title's frames (FSR frame generation paced by the layer, on
//! AMD): of high priority, so that a picture reaches the screen when it is due and not behind whatever the title's next
//! frame has sent to the card meanwhile. The swap chain is made on it, and only the queue it is made on may write its
//! buffers (another one's write loses the device: DXGI_ERROR_ACCESS_DENIED): a frame the layer shows as it is, still
//! drawn on the graphics queue, is drawn into a stand-in there and copied from it here.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

/// A list of ours, its allocator and the value signalled behind its last run.
type List = (ID3D12CommandAllocator, ID3D12GraphicsCommandList, u64);

struct Show {
    queue: ID3D12CommandQueue,
    /// Signalled by the show queue, for the graphics queue.
    shown: ID3D12Fence,
    /// Signalled by the graphics queue, for the show queue.
    copied: ID3D12Fence,
    value: AtomicU64,
    stand_in: Mutex<Option<ID3D12Resource>>,
    lists: Mutex<Vec<List>>,
}

// SAFETY: host objects that are free-threaded, and lists used under their lock.
unsafe impl Send for Show {}
// SAFETY: as above.
unsafe impl Sync for Show {}

static SHOW: OnceLock<Option<Show>> = OnceLock::new();
/// The swap chain was made on it.
static USED: AtomicBool = AtomicBool::new(false);

/// The queue the swap chain is to be made on: ours where frame generation paced by the layer was asked for on an AMD card,
/// none (the graphics queue) elsewhere. `LARP_FG_OWN_QUEUE=0`: never.
pub(crate) fn for_swap_chain(host: &crate::host::Host) -> Option<&'static ID3D12CommandQueue> {
    let wanted = host.is_amd()
        && std::env::var("LARP_FG_OWN_QUEUE").map_or(true, |v| v.trim() != "0")
        && !crate::xefg::on()
        && !crate::streamline::active()
        && !crate::fsrfg::proxy_asked()
        && crate::dlssfg::fsr_asked();
    let show = if wanted { SHOW.get_or_init(|| make(&host.device)).as_ref() } else { None };
    USED.store(show.is_some(), Relaxed);
    if show.is_some() {
        tracing::info!("frame generation: pictures are shown from a queue of their own, each when the card has made it");
    }
    show.map(|s| &s.queue)
}

fn make(device: &ID3D12Device) -> Option<Show> {
    // SAFETY: plain object creation.
    let made = unsafe {
        (|| -> windows::core::Result<Show> {
            Ok(Show {
                queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    Priority: D3D12_COMMAND_QUEUE_PRIORITY_HIGH.0,
                    ..Default::default()
                })?,
                shown: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                copied: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                value: AtomicU64::new(0),
                stand_in: Mutex::new(None),
                lists: Mutex::new(Vec::new()),
            })
        })()
    };
    made.inspect_err(|e| tracing::warn!(error = %e, "frame generation: no queue of its own; shown from the graphics queue")).ok()
}

fn used() -> Option<&'static Show> {
    if USED.load(Relaxed) { SHOW.get().and_then(Option::as_ref) } else { None }
}

/// The queue the swap chain presents on, if it is ours.
pub(crate) fn queue() -> Option<&'static ID3D12CommandQueue> {
    used().map(|s| &s.queue)
}

/// What the graphics queue draws a frame into in the place of `back`, the swap chain's buffer (`back` itself where the swap
/// chain is on the graphics queue); at rest in the same state. None: there is no memory for it.
pub(crate) fn stand_in(device: &ID3D12Device, back: &ID3D12Resource) -> Option<ID3D12Resource> {
    let Some(s) = used() else { return Some(back.clone()) };
    // SAFETY: live resources; plain object creation.
    unsafe {
        let want = back.GetDesc();
        let mut held = s.stand_in.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(have) = held.as_ref() {
            let d = have.GetDesc();
            if (d.Width, d.Height, d.Format) == (want.Width, want.Height, want.Format) {
                return Some(have.clone());
            }
        }
        // (The old one: its size went with a resize, which waited for both queues.)
        *held = None;
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: want.Width,
            Height: want.Height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: want.Format,
            SampleDesc: want.SampleDesc,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            ..Default::default()
        };
        let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        let result = device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_PRESENT, None, &mut made);
        if let Err(e) = result {
            said(Err(e));
        }
        held.clone_from(&made);
        made
    }
}

/// `graphics` is about to draw into the stand-in: once the show queue has copied the last frame out of it.
pub(crate) fn before_copy(graphics: &ID3D12CommandQueue) {
    let Some(s) = used() else { return };
    let value = s.value.load(Relaxed);
    // SAFETY: our queue and fence, whose signal was sent already.
    unsafe {
        if s.shown.GetCompletedValue() < value {
            said(graphics.Wait(&s.shown, value));
        }
    }
}

/// `graphics` was sent the list that draws into `from`, the stand-in: it is copied into `back`, the swap chain's buffer, for
/// the present that follows.
pub(crate) fn before_present(device: &ID3D12Device, graphics: &ID3D12CommandQueue, from: &ID3D12Resource, back: &ID3D12Resource) {
    let Some(s) = used() else { return };
    let value = s.value.load(Relaxed) + 1;
    // SAFETY: our queues, fences and lists (one whose last run has finished); two resources of one description, both at rest
    // in the present state.
    let ran = unsafe {
        (|| -> windows::core::Result<()> {
            graphics.Signal(&s.copied, value)?;
            s.queue.Wait(&s.copied, value)?;
            let mut lists = s.lists.lock().unwrap_or_else(|e| e.into_inner());
            let finished = s.shown.GetCompletedValue();
            let at = match lists.iter().position(|l| l.2 <= finished) {
                Some(i) => i,
                None => {
                    let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                    let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                    list.Close()?;
                    lists.push((allocator, list, 0));
                    lists.len() - 1
                }
            };
            let (allocator, list, sent) = &mut lists[at];
            allocator.Reset()?;
            list.Reset(&*allocator, None)?;
            let turn = |resource, before, after| crate::host::transition(resource, before, after);
            let (rest, read, write) = (D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
            list.ResourceBarrier(&[turn(from, rest, read), turn(back, rest, write)]);
            list.CopyResource(back, from);
            list.ResourceBarrier(&[turn(from, read, rest), turn(back, write, rest)]);
            list.Close()?;
            s.queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            *sent = value;
            Ok(())
        })()
    };
    said(ran);
    s.value.store(value, Relaxed);
    // SAFETY: our queue and fence. (Whatever failed above: the graphics queue waits for this value.)
    said(unsafe { s.queue.Signal(&s.shown, value) });
}

/// Waits until the show queue has run everything (before the swap chain's buffers go).
pub(crate) fn idle() {
    let Some(s) = used() else { return };
    let value = s.value.fetch_add(1, Relaxed) + 1;
    // SAFETY: our queue and fence.
    if unsafe { s.queue.Signal(&s.shown, value) }.is_err() {
        return;
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    // SAFETY: our fence.
    while unsafe { s.shown.GetCompletedValue() } < value && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
}

fn said(result: windows::core::Result<()>) {
    if let Err(e) = result {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(error = %e, "frame generation: the show queue could not be put in line (said once)");
        }
    }
}
