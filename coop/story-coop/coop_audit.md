Bugs and edge cases
High
Any player can take Story Host with /passhost, with no consent and no save upload.
Server::pass_story_host (server/src/lib.rs) never checks that the requester is the current host.
The client's non-host path (coop.rs::coop_pass_story_host) sends it straight away.
The host's save from the last few seconds is then overwritten by whatever the friend uploads.
The host's SettingsProfileSettings is packed into the shared save.
fingerprint_dir and unpack skip it, but pack_save_zip uses collect_files without that exclusion.
The host's settings container is uploaded and downloadable by the friend.
A friend with no settings container yet gets the host's installed on first join.
The shared-save HTTP service and the session password are weak over the internet.
Cleartext HTTP means the password in X-Coop-Password can be sniffed. It is the same password as the UDP session.
Uploads are allowed from any loopback peer. Behind a tunnel or reverse proxy, every remote caller looks like loopback.
With no password set, /save/download needs no authentication.
Anyone can fill the 8 HTTP slots and block the friend's save download.
MAX_CONCURRENT_REQS = 8, and each read gets a fresh 15 s timeout.
A trickling client holds a slot indefinitely, and the friend gets "503 busy".
The kits force REVIVED_GAME_THREAD=0, so the session tick runs on revived-main, not the game thread.
GameApi says every method is called on the game thread. RealGame::local_state, camera and the vehicle readers now read game memory from another thread. Reads can tear.
The 0.8.1 timing numbers may not describe the config the kits actually ship. verify
Medium
Stale-car removal in drive_car can delete a car with the body still inside. When stale is true (model changed or car dead), it calls car.remove() without waiting for the body to leave. The passenger path elsewhere in the same function does wait, because "deleting a car can take its occupant". Car::remove for a young car moves it 300 m up and defers deletion, which is fine for the car but not for an occupant.
The 0.8.1 spot-clearing fix covers only part of the cases.
Copies still being set up take the safe car.remove() path.
Adopted copies and anything found in handed_cars go to engine::delete_vehicle directly. That is deliberate, since they aren't ours to free.
Anything the game is mid-processing, including adopted cars, is still deleted outright.
The loans/loan_notes entries for a deleted copy may linger. verify
The join script can fail on a hash mismatch when nothing is wrong. Join-StoryCoop.ps1 fetches /save/meta and /save/download as two requests. If a new revision lands between them, the download's SHA doesn't match the meta SHA and the script throws. It should trust the download response's own X-Save-Sha256 header.
A half-deleted save is possible.
Both scripts run Remove-Item $UserSave -Recurse -Force under $ErrorActionPreference='Stop'.
If the game is running or a file is locked, the script dies mid-delete.
The personal backup only exists from the first run, because the marker file stops later backups. Later runs have no fresh backup.
A friend's live save can be overwritten while playing. download_and_apply swaps containers in the save folder during a session. If the rename fails because the game holds a handle, it falls back to in-place writes while the game may be reading. That can mix old and new files.
Held events can block each other.
Session::held is a FIFO with per-event release times, but release_held only checks the front.
A Shot with an 80 ms delay queued behind a host VehicleStatus with a 300 ms delay waits for it. The wait is capped at MAX_HOLD_US (400 ms).
Effects show late and out of order.
The net-to-tick channels are unbounded and uncoalesced.
When the tick stalls (loading, about 30 s), snapshots and ambient messages pile up.
The first tick after the stall drains all of them at once, which causes a hitch.
NEWS_IN doesn't help here.
A reconnect can be delayed by up to 200 ms. In entry.rs, when ended is true (phase Refused or Closed), the loop sleeps 200 ms per iteration. The first tick after a reconnect waits for that sleep. The same sleep runs inside the retry path.
The pause patch applies to the whole session. keep_running(phase == Joined) disables pausing even when the partner isn't there (friend alone, or reconnecting). Pausing could depend on whether another player is actually connected. Also, hands_off blocks only the 48 listed inputs. Others (weapon wheel and similar) can still leak through a menu. Neither the 0.7.0 menu behaviour nor the cutscene, alt-tab and death cases have been tested in a real session.
The server clock may override the save's time of day.
The server sends Clock every 30 s with clock_start 720 and 2 s per game minute, and the kit config doesn't set either.
If the game applies it (A100 hook), Story Mode's save time (for example 01:47 AM) gets overridden for both players. This could affect time-gated missions and shops. verify
A failed host upload retries every 2 s forever. In save_watcher, pending_fp is cleared on failure while last_fp is not. The next loop re-sets pending_fp and repacks (a whole-save CRC32 and read). There is no backoff, and the log fills up.
/swap is effectively undone. Any player can send it. The host's client then reports its live role back and the server flips it back. Partner roles flicker for a moment.
Save backups sort wrongly past rev 9999. rev-{:04} filenames sort lexicographically, so prune_backups would delete the wrong files. This is unlikely to matter in practice.
Low
store_zip only checks the PK\x03\x04 magic, not the zip structure. A malformed upload becomes the canonical save and every friend download fails.
The first reliable event queue (urgent() in conn.rs) leaves out SaveSynced, so a save announcement can wait behind bulk join data. The Heard/damage logic is otherwise sound.
Packet::decode rejects the whole packet on an unknown event type. The MIN_PATCH_0_0 floor only protects 0.0.x servers, and no floor exists for 0.8.x patch versions. A new event in a patch build silently drops whole packets (State included) from older peers.
RTT samples include the peer's ack delay (up to 10 ms of waiting, or a full tick on the server). That slightly inflates resend timers and rtt_us.
Packets carry no authentication or encryption after the join. Chat, state and the session id are visible, and a spoofed Bye could kick a player. This is hard to exploit but possible on shared networks.
build_store_zip writes the file count as u16. It wraps above 65,535 files.
The kit scripts default to a developer path (H:\Downloads\Larp), and the password is stored in plaintext JSON.
Race conditions
WORLD and DESIRED contention. The game-frame callback skips its whole world tick and frame_out when DESIRED.try_lock() fails (SKIP_DESIRED). publish holds that lock while it rebuilds all views. A skipped frame leaves LOCAL_FRAME stale, so sender timestamps jitter. ambient_out locking WORLD from the mod thread could stall it behind the game thread's tick, or the reverse. verify
Save upload during a host change. allowed_uploader is captured at accept time. An upload already accepted from the old host can land after the new host's first upload.
COOP_ROLES and SAVE_SYNC_IN are cleared and refilled by different threads. is_story_host() can briefly read "not host" around a reconnect. The save watcher's was_host handling is the only protection, and I think it's adequate.
The pause byte write is racy but benign. write_code is a single byte write, and the volatile reset of ASKED races the game's own frame copy.
Welcome ordering. hello() pushes the join events before welcome(), then assign_coop_role_on_join queues CoopRole and SaveSynced. That is fine for in-order delivery, but there is a window where the roster is fresh and the roles aren't.
Netcode optimisations
Ambient entities are re-sent in full every report. The host sends all entities every 100 ms, so each gets a new order value and the server's since filter (which skips unchanged ones) never filters anything. Near-reports skip only entities that haven't moved. A "send only if changed, refresh every ~500 ms" rule would cut the largest stream (about 144 entities × 31 B × 10 Hz, doubled by say_twice on lossy links).
Vehicle player state duplicates data. In a car, the ped's position and velocity repeat the vehicle's (36 B). Float64 positions could be sent as float32 offsets from a periodic anchor. Together that's roughly 40% off in-car state.
Server tick resends the newest state every 100 ms with the same timestamp. At 20 Hz client packets that is mostly redundant. Resend only when a loss is detected, or reduce it.
Per-packet allocation and double encoding. Connection::build encodes the packet once for its size, and the caller encodes it again. Event::wire_len allocates a vec for every in-flight event. A reusable buffer and a computed size would remove this.
Polling threads. The net thread, revived-main and the server all loop on 0.5 ms naps. A blocking recv with timeout on a reader thread would remove up to 0.5 ms latency per hop and roughly 2,000 wakeups per second per thread.
Clock sync. Lowest-RTT-of-8 resamples each second, so the offset can step when the best sample rolls off. The 5% slew hides it. Asymmetric links (slow upload) bias each client's clock by (up − down)/2. That's an NTP limit, but worth knowing for an ADSL friend.
Save transfer. Cleartext HTTP is paced to 320 KB/s while playing. A 4 MB save takes 12 s and the client has a fixed 15 s read timeout. A bigger save could time out and retry forever. Adding resume (Range) or compression would help.