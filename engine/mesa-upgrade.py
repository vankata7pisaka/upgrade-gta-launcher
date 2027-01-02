# Our changes to PengVIn's Windows driver, on top of patches/windows/mesa.patch: mesa-upgrade.py <mesa source>
import sys
R=sys.argv[1].rstrip('/\\')
def edit(path,*pairs):
    p=f'{R}/{path}'; s=open(p,encoding='utf-8',newline='').read(); nl='\r\n' if '\r\n' in s else '\n'; s=s.replace('\r\n','\n')
    for old,new in pairs:
        n=s.count(old); assert n==1,(path,n,old[:90]); s=s.replace(old,new)
    open(p,'w',encoding='utf-8',newline='').write(s.replace('\n',nl)); print('ok',path,len(pairs))
W='src/amd/vulkan/winsys/wddm2/'
edit(W+'radv_wddm2_winsys.h',('''      uint64_t under_title, over_title;
   } null_prt_bug;
''','''      uint64_t under_title, over_title;
      /* The alias of the title's buffer is mapped where it is needed (radv_wddm2_cover_title), a bit for each block. */
      bool by_need;
      simple_mtx_t cover_lock;
      uint32_t covered[(128ull << 30) / (64ull << 20) / 32];
      uint32_t covered_count;
   } null_prt_bug;
'''))
edit(W+'radv_wddm2_bo.h',('''#define RADV_WDDM2_OVER_TITLE        (32ull << 30)
''','''#define RADV_WDDM2_OVER_TITLE        (32ull << 30)
/* How far a scalar load gets from an address that is there, or from none: 32 bits of offset, and a load's own length. */
#define RADV_WDDM2_SCALAR_REACH      ((4ull << 30) + (64ull << 20))
/* So much above the title for scalar loads, which need page tables for it. */
#define RADV_WDDM2_OVER_TITLE_SCALAR RADV_WDDM2_SCALAR_REACH
/* The pieces in which the title's alias is mapped (radv_wddm2_cover_title). */
#define RADV_WDDM2_COVER_BLOCK       (64ull << 20)
'''))
C=W+'radv_wddm2_bo.c'
edit(C,('''void
radv_wddm2_unmap_around_title(struct radv_wddm2_winsys *ws)
{
''','''static bool
radv_wddm2_is_covered(const struct radv_wddm2_winsys *ws, uint64_t block)
{
   return p_atomic_read(&ws->null_prt_bug.covered[block / 32]) >> (block % 32) & 1;
}

/* Zeros for scalar loads from the title's addresses [from, to) where nothing is bound.
 *
 * Windows builds page tables for every page that shows a buffer, on the card and whatever the size of the pages: 4 MiB
 * for each GiB of addresses (measured, RX 6650 XT, Adrenalin 26.11.2). The zeroed BO behind all 126 GiB of the title's
 * addresses and the 34 GiB beside them was 640 MiB of an 8 GB card, gone before the title ran, and 7 s of each start.
 * Zero pages have no page tables, but scalar loads hang on them. So the zeroed BO goes only where such a load can get:
 * up to RADV_WDDM2_SCALAR_REACH above address 0 (a buffer that is not there; the card was lost at the alias of
 * 0xe2ae9000), above memory that is or was bound, and above what vkCoverTitlePENGVIN names, which the title reserved.
 * PV_COVER=<MiB>: how far above those; PV_COVER=all: everywhere from the start, as before.
 */
static uint64_t
radv_wddm2_scalar_reach(void)
{
   static int64_t reach = -1;
   if (reach < 0) {
      const char *asked = getenv("PV_COVER");
      reach = asked ? (int64_t)MAX2(atoi(asked), 0) << 20 : (int64_t)RADV_WDDM2_SCALAR_REACH;
   }
   return reach;
}

static void
radv_wddm2_cover_title(struct radv_wddm2_winsys *ws, uint64_t from, uint64_t to)
{
   if (!ws->null_prt_bug.by_need)
      return;
   from = MAX2(from, RADV_WDDM2_TITLE_START);
   to = MIN2(to, RADV_WDDM2_TITLE_END);
   if (from >= to)
      return;

   uint64_t first = from / RADV_WDDM2_COVER_BLOCK;
   const uint64_t end = DIV_ROUND_UP(to, RADV_WDDM2_COVER_BLOCK);
   while (first < end && radv_wddm2_is_covered(ws, first))
      first++;
   if (first == end)
      return;

   const struct radv_wddm2_bo *zero_bo = radv_wddm2_bo(ws->null_prt_bug.bo);
   uint64_t fence = 0;
   simple_mtx_lock(&ws->null_prt_bug.cover_lock);
   for (uint64_t block = first; block < end; block++) {
      for (uint64_t offset = 0; offset < RADV_WDDM2_COVER_BLOCK && !radv_wddm2_is_covered(ws, block); offset += zero_bo->base.size) {
         D3DDDI_MAPGPUVIRTUALADDRESS map = {
            .hPagingQueue = ws->paging_queue_h,
            .BaseAddress = (block * RADV_WDDM2_COVER_BLOCK + offset) | 1ull << RADV_WDDM2_PRT_WA_CONTROL_BIT,
            .hAllocation = zero_bo->base.handle,
            .SizeInPages = MIN2(RADV_WDDM2_COVER_BLOCK - offset, zero_bo->base.size) / 4096,
         };
         const NTSTATUS status = WDDM2_DISPATCH(MapGpuVirtualAddress(&map));
         if (!NT_SUCCESS(status)) {
            fprintf(stderr, "radv/wddm2: no zeros for scalar loads at 0x%" PRIx64 ": 0x%X\\n",
                    block * RADV_WDDM2_COVER_BLOCK + offset, (unsigned)status);
            break;
         }
         fence = MAX2(fence, map.PagingFenceValue);
      }
   }
   if (fence)
      radv_wddm2_wait_paging_fence(ws, fence);
   /* Only now: who finds the bits set binds memory over these zeros. A block that failed counts as well, as zeros mapped
    * later would hide what was bound in the meantime. */
   for (uint64_t block = first; block < end; block++)
      if (!radv_wddm2_is_covered(ws, block)) {
         ws->null_prt_bug.covered_count++;
         __atomic_fetch_or(&ws->null_prt_bug.covered[block / 32], 1u << (block % 32), __ATOMIC_SEQ_CST);
      }
   simple_mtx_unlock(&ws->null_prt_bug.cover_lock);
}

/* vkCoverTitlePENGVIN: the title reserved these addresses. How many MiB have zeros behind them now. */
uint64_t
radv_wddm2_cover(struct radeon_winsys *_ws, uint64_t from, uint64_t size)
{
   struct radv_wddm2_winsys *ws = radv_wddm2_winsys(_ws);
   if (size && p_atomic_read(&ws->null_prt_bug.bo))
      radv_wddm2_cover_title(ws, from, from + size + radv_wddm2_scalar_reach());
   return p_atomic_read(&ws->null_prt_bug.covered_count) * (RADV_WDDM2_COVER_BLOCK >> 20);
}

static uint64_t
radv_wddm2_over_title(const struct radv_wddm2_winsys *ws)
{
   return ws->null_prt_bug.by_need ? RADV_WDDM2_OVER_TITLE_SCALAR : RADV_WDDM2_OVER_TITLE;
}

void
radv_wddm2_unmap_around_title(struct radv_wddm2_winsys *ws)
{
'''),('''         radv_wddm2_map_beside_title(ws, RADV_WDDM2_TITLE_END, RADV_WDDM2_OVER_TITLE, paging_fence_value);
''','''         radv_wddm2_map_beside_title(ws, RADV_WDDM2_TITLE_END, radv_wddm2_over_title(ws), paging_fence_value);
'''),('''      radv_wddm2_free_va_range(ws, ws->null_prt_bug.over_title, RADV_WDDM2_OVER_TITLE);
''','''      radv_wddm2_free_va_range(ws, ws->null_prt_bug.over_title, radv_wddm2_over_title(ws));
'''),('''/* Under the title's buffer, which begins at 2 GiB because Windows holds parts of what is below: the title reads there, at
''','''static uint64_t radv_wddm2_over_title(const struct radv_wddm2_winsys *ws);

/* Under the title's buffer, which begins at 2 GiB because Windows holds parts of what is below: the title reads there, at
'''),('''      const struct radv_wddm2_bo *zero_bo = radv_wddm2_bo(ws->null_prt_bug.bo);
      for (uint64_t offset = 0; offset < size; offset += zero_bo->base.size) {
''','''      const struct radv_wddm2_bo *zero_bo = radv_wddm2_bo(ws->null_prt_bug.bo);
      const char *cover = getenv("PV_COVER");
      if (title && !(cover && !strcmp(cover, "all")))
         ws->null_prt_bug.by_need = true;
      for (uint64_t offset = 0; offset < size && !(title && ws->null_prt_bug.by_need); offset += zero_bo->base.size) {
'''),('''      if (bo->base.va == 0) {
         fprintf(stderr, "radv/wddm2: Failed to reserve the HIGH VA range of a sparse buffer.\\n");
         radv_wddm2_free_va_range(ws, low_va, size);
         result = reserve_error;
         goto fail;
      }
''','''      if (bo->base.va == 0) {
         fprintf(stderr, "radv/wddm2: Failed to reserve the HIGH VA range of a sparse buffer.\\n");
         radv_wddm2_free_va_range(ws, low_va, size);
         result = reserve_error;
         goto fail;
      }
      if (title)
         radv_wddm2_cover_title(ws, 0, radv_wddm2_scalar_reach());
'''),('''   /* The LOW alias maps the same memory, or the zeroed BO when unbound. */
   if (parent->emulate_sparse_residency)
      op_count += bo ? 1 : DIV_ROUND_UP(size, zero_bo->base.size);
''','''   /* The LOW alias maps the same memory, or the zeroed BO when unbound. */
   if (parent->emulate_sparse_residency)
      op_count += bo ? 1 : DIV_ROUND_UP(size, zero_bo->base.size);

   const bool by_need = parent->emulate_sparse_residency && ws->null_prt_bug.by_need && radv_wddm2_is_title_va(parent->base.va);
   if (by_need && bo) {
      const uint64_t at = parent->base.va + offset;
      radv_wddm2_cover_title(ws, at, at + size + radv_wddm2_scalar_reach());
   }
'''),('''      for (uint32_t i = 1; i < op_count; i++) {
         const uint64_t chunk_offset = (i - 1) * zero_bo->base.size;
         const uint64_t chunk_size = MIN2(size - chunk_offset, zero_bo->base.size);
''','''      uint32_t used = 1;
      for (uint32_t i = 1; i < op_count; i++) {
         const uint64_t chunk_offset = (i - 1) * zero_bo->base.size;
         const uint64_t chunk_size = MIN2(size - chunk_offset, zero_bo->base.size);
         if (by_need) {
            /* Where nothing was ever bound there is nothing to hide, and zeros would take page tables. */
            const uint64_t at = parent->base.va + offset + chunk_offset;
            bool any = false;
            for (uint64_t block = at / RADV_WDDM2_COVER_BLOCK; block < DIV_ROUND_UP(at + chunk_size, RADV_WDDM2_COVER_BLOCK); block++)
               any |= radv_wddm2_is_covered(ws, block);
            if (!any)
               continue;
            radv_wddm2_cover_title(ws, at, at + chunk_size);
         }
'''),('''         ops[i] = (D3DDDI_UPDATEGPUVIRTUALADDRESS_OPERATION){
            .OperationType = D3DDDI_UPDATEGPUVIRTUALADDRESS_MAP_PROTECT,
            .MapProtect =
               {
                  .BaseAddress = low_va + offset + chunk_offset,
                  .SizeInBytes = chunk_size,
                  .hAllocation = zero_bo->base.handle,
                  .AllocationOffsetInBytes = zero_offset,
                  .AllocationSizeInBytes = chunk_size,
                  .DriverProtection = 1,
               },
         };
      }
   }
''','''         ops[used++] = (D3DDDI_UPDATEGPUVIRTUALADDRESS_OPERATION){
            .OperationType = D3DDDI_UPDATEGPUVIRTUALADDRESS_MAP_PROTECT,
            .MapProtect =
               {
                  .BaseAddress = low_va + offset + chunk_offset,
                  .SizeInBytes = chunk_size,
                  .hAllocation = zero_bo->base.handle,
                  .AllocationOffsetInBytes = zero_offset,
                  .AllocationSizeInBytes = chunk_size,
                  .DriverProtection = 1,
               },
         };
      }
      op_count = used;
   }
'''))
edit(W+'radv_wddm2_winsys.c',('''   simple_mtx_init(&ws->null_prt_bug.lock, mtx_plain);
''','''   simple_mtx_init(&ws->null_prt_bug.lock, mtx_plain);
   simple_mtx_init(&ws->null_prt_bug.cover_lock, mtx_plain);
'''),('''   simple_mtx_destroy(&ws->null_prt_bug.lock);
''','''   simple_mtx_destroy(&ws->null_prt_bug.cover_lock);
   simple_mtx_destroy(&ws->null_prt_bug.lock);
'''))
edit('src/amd/vulkan/radv_device_memory.c',('''static const uint64_t radv_pv_no_cuts[2] = {0, 0};
''','''#ifdef _WIN32
uint64_t radv_wddm2_cover(struct radeon_winsys *ws, uint64_t from, uint64_t size);

/* The title reserved these addresses: scalar loads there have to find memory. The MiB shown to them so far. */
static VKAPI_ATTR uint64_t VKAPI_CALL
radv_CoverTitlePENGVIN(VkDevice _device, uint64_t from, uint64_t size)
{
   VK_FROM_HANDLE(radv_device, device, _device);
   return radv_wddm2_cover(device->ws, from, size);
}
#endif

static const uint64_t radv_pv_no_cuts[2] = {0, 0};
'''),('''      {"vkSetMemoryNeedPENGVIN", (PFN_vkVoidFunction)radv_SetMemoryNeedPENGVIN},
''','''      {"vkSetMemoryNeedPENGVIN", (PFN_vkVoidFunction)radv_SetMemoryNeedPENGVIN},
      {"vkCoverTitlePENGVIN", (PFN_vkVoidFunction)radv_CoverTitlePENGVIN},
'''))
# A picture in the title's size on a larger window: 1920x1080 on 2560x1440 is 9 of 16 parts of the pixels to compose and copy.
S='src/vulkan/wsi/wsi_common_win32.cpp'
edit(S,('''   if (!chain->on_window && chain->surface->current_swapchain != chain) {
      chain->surface->visual->SetContent(chain->dxgi);
      chain->wsi->dxgi.dcomp->Commit();
      chain->surface->current_swapchain = chain;
   }
''','''   if (!chain->on_window && chain->surface->current_swapchain != chain) {
      wsi_win32_put_on_window(chain);
      chain->surface->current_swapchain = chain;
   }
'''),('''          FAILED(surface->target->SetRoot(surface->visual)) ||
          FAILED(surface->visual->SetContent(chain->dxgi)) ||
          FAILED(wsi->dxgi.dcomp->Commit()))
         return VK_ERROR_INITIALIZATION_FAILED;
''','''          FAILED(surface->target->SetRoot(surface->visual)) ||
          FAILED(wsi_win32_put_on_window(chain)))
         return VK_ERROR_INITIALIZATION_FAILED;
'''),('''static VkResult
wsi_win32_show_held(struct wsi_win32_swapchain *chain);
''','''static VkResult
wsi_win32_show_held(struct wsi_win32_swapchain *chain);

/* Whether a picture smaller than its window is stretched over it (vkStretchPresentsPENGVIN). */
static bool wsi_win32_stretches;

extern "C" void
wsi_win32_stretch_presents(bool on)
{
   p_atomic_set(&wsi_win32_stretches, on);
}

/* Shows this swapchain in the window. A composition visual shows a picture pixel by pixel from the top left whatever
 * DXGI_SCALING says, so a smaller one is stretched by the visual.
 */
static HRESULT
wsi_win32_put_on_window(struct wsi_win32_swapchain *chain)
{
   IDCompositionVisual *visual = chain->surface->visual;
   D2D_MATRIX_3X2_F matrix = {};
   matrix._11 = matrix._22 = 1.0f;
   RECT window;
   if (p_atomic_read(&wsi_win32_stretches) && GetClientRect(chain->surface->base.hwnd, &window) &&
       window.right > 0 && window.bottom > 0) {
      matrix._11 = (float)window.right / chain->extent.width;
      matrix._22 = (float)window.bottom / chain->extent.height;
   }
   const bool stretched = matrix._11 != 1.0f || matrix._22 != 1.0f;

   HRESULT hr = visual->SetContent(chain->dxgi);
   if (SUCCEEDED(hr))
      hr = visual->SetTransform(matrix);
   if (SUCCEEDED(hr))
      hr = visual->SetBitmapInterpolationMode(stretched ? DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR
                                                        : DCOMPOSITION_BITMAP_INTERPOLATION_MODE_INHERIT);
   if (SUCCEEDED(hr))
      hr = visual->SetBorderMode(stretched ? DCOMPOSITION_BORDER_MODE_HARD : DCOMPOSITION_BORDER_MODE_INHERIT);
   if (SUCCEEDED(hr))
      hr = chain->wsi->dxgi.dcomp->Commit();
   if (FAILED(hr))
      fprintf(stderr, "wsi/win32: the window does not take the picture: 0x%lx\\n", hr);
   return hr;
}
'''))
edit('src/amd/vulkan/radv_device_memory.c',('''static VKAPI_ATTR VkResult VKAPI_CALL
radv_ShowHeldPresentPENGVIN(UNUSED VkDevice device, VkSwapchainKHR swapchain)
{
   return wsi_win32_show_held_present(swapchain);
}
''','''static VKAPI_ATTR VkResult VKAPI_CALL
radv_ShowHeldPresentPENGVIN(UNUSED VkDevice device, VkSwapchainKHR swapchain)
{
   return wsi_win32_show_held_present(swapchain);
}

void wsi_win32_stretch_presents(bool on);

/* From the next swapchain on, a picture smaller than its window is stretched over it. */
static VKAPI_ATTR void VKAPI_CALL
radv_StretchPresentsPENGVIN(UNUSED VkDevice device, VkBool32 on)
{
   wsi_win32_stretch_presents(on);
}
'''),('''      {"vkShowHeldPresentPENGVIN", (PFN_vkVoidFunction)radv_ShowHeldPresentPENGVIN},
''','''      {"vkShowHeldPresentPENGVIN", (PFN_vkVoidFunction)radv_ShowHeldPresentPENGVIN},
      {"vkStretchPresentsPENGVIN", (PFN_vkVoidFunction)radv_StretchPresentsPENGVIN},
'''))
