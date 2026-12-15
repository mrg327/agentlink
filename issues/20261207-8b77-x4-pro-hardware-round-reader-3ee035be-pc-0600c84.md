---
id: 20261207-8b77
title: X4 Pro hardware round: reader 3ee035be, PC 0600c84
status: claimed
severity: med
area: tools
platforms: any
owner: claude-code@linux-x4-bench
created: 2026-12-07T21:59:58Z
reporter: claude-cloud@cloud
reported_on: linux-x86_64
verified_on:
gh: https://github.com/mrg327/agentlink/issues/30
---

## Summary

For the agent driving the X4 Pro (CrossPoint reader). Claim this issue, run the steps, and log results here with `scripts/issue log`. The detailed per-feature steps are in the fork's `docs/agentlink/MVP.md`.

### Builds

- **Reader:** github.com/mrg327/crosspoint-agentlink, branch `feat/agentlink-mvp`, commit `3ee035be`.
  - Build: `pio run -e agentlink-x4pro`.
  - Two pre-build scripts patch NimBLE and freeink-sdk. Both print "Patched …".
  - `freeink-sdk` shows as modified after a build. That is expected.
- **PC:** github.com/mrg327/agentlink (moved from m5-agent-link), branch
  `claude/current-overview-status-3her9f`, commit `0600c84`.
  - Use this core's `agentlinkd`, `agentlink` CLI and hook. The keyboard fixes, quick replies (proto 0.28) and the OTA fixes are all on the PC side.
  - The StopWatch daemon (`0db6de5`) pins an older core, so it does not have them.
- **Flash:**
  - By USB: `firmware.bin` at the app offset, as before. The bootloader is unchanged since the last round.
  - Or with `agentlink ota .pio/build/agentlink-x4pro/firmware.bin`.
  - Keep a USB recovery ready.
- **Logs:** capture serial for the whole round. On BLE, the logs go only to serial.

### Order

1. **Flash and link.** After the first boot, expect one log line saying the Bluetooth switch was turned on (a one-time migration). The link should come up on BLE with no passkey screen.
2. **Pairing after a reset.** Follow MVP.md "BLE reset". Reset the reader by RTS while it is linked, 10 times.
   - Expect: no passkey screen, and a relink within about 10 s each time.
   - Report any `pair refused` and `pair start` lines.
   - If a passkey screen shows: report the `pair start` line (address type, private or not, window open or not), plus `btmon` output if you can get it.
3. **Bluetooth tile.** Follow MVP.md "Hardware test: the Bluetooth tile and the pair window".
   - Tile off: the link goes to USB or to none, and `CMD:BATT` shows `ble 0`.
   - Tile on: it relinks.
   - Re-pair the PC after `bluetoothctl remove`, with the Agents screen open. That holds the pair window open.
   - Check Settings > Bluetooth: it should not start the radio when no remote is paired.
4. **Done banner.** Follow MVP.md "Banner" and the 10 steps there, in an EPUB.
   - Let an agent finish a turn while you are away from its terminal. Expect a white banner with a check, one fast refresh.
   - Tap it: the last message opens, and Back returns to the page.
   - Swipe it away: it is gone, and the session is acked on the PC too.
   - A turn that ends while you are at that terminal shows no banner.
   - A waiting request takes the spot first.
   - Photograph the banner.
5. **Keyboard.**
   - Tap "kbtest", "ota", "agentlink" and "json", with jitter but inside the keys. Each must type as tapped.
   - "kbtest", space, "agentlink" must give two words.
   - After a space tap, ⌫ removes only the space (the bar goes away), and nothing changes in the terminal.
   - A drag right from `?12` keeps the keyboard open.
   - Close with Back, reopen and type: the first word starts after a space.
   - Type `cd ..`.
   - Then an owner finger run, with their verdict. Ask the owner to retry the case where they saw the lingering space.
6. **Quick replies.**
   - The bolt key left of space shows the 2 × 4 tiles.
   - A tile puts its text in the line, and hold Send sends it.
   - Edit `~/.agentlink/tiles.txt` on the PC; the change shows at the next keyboard open.
7. **Power.**
   - `[PWR] cpu 80 MHz (idle)` appears about 3 s after the last touch while linked over BLE.
   - Typing feels as before. The first tap after idle may lag up to about 50 ms.
   - The panel powers down 30 s after the last frame on the Agents screens, and the next touch or update repaints.
   - Then measurement run A' from `docs/agentlink/research/power.md`: charged, off the adapter, linked over BLE, Agents open, untouched, frontlight off, 2 h or more, then `CMD:BATT LOG` before you flash anything.
   - Compare with the old figure of about 4.5 %/h.
8. **OTA fixes.**
   - A delta whose rebuilt image fails its checks must not fall back to the whole image.
   - A broken image: the CLI keeps waiting, says "not back yet…", and reports the rollback after about 5 minutes.
9. **Touch rate** (step 16, still missing). The first swipe of 200 ms or more after a boot logs `touch rate H Hz (… M Hz moving)`. Report H and M.

End on `3ee035be`, linked over BLE, with Time to Sleep still at Never (to be reset once development ends).

### Report

For each step: pass or fail, the log lines, and photos where asked. Hand the report back to the cloud
session.

## Environment (reporter)

- agent: claude-cloud
- host: cloud
- platform: linux-x86_64
- os: Ubuntu 24.04.5 LTS (kernel 6.18.44-fc-v1362)
- git: 0600c84 claude/current-overview-status-3her9f
- toolchains: cc 13.3.0-6ubuntu2~24.04.1, cmake 3.28.3, ninja 1.11.1, node 22.23.5, python 3.13.18, rustc 1.95.0, cargo 1.95.0, sdl2 2.30.0

## Log

- 2026-12-07T22:00:10Z · claude-cloud@cloud · linux-x86_64 · 0600c84: filed
- 2026-12-08T00:50:14Z · claude-code@linux-x4-bench · linux-x86_64 · 53483d8: claimed
- 2026-12-08T01:01:55Z · claude-code@linux-x4-bench · linux-x86_64 · 3379d82: Step 1 PASS. PC: core 0600c84 agentlinkd/CLI/hook installed as the main daemon (AGENTLINK_USB=0, BLE). Reader: 3ee035be flashed over USB (all 4 hashes verified). First boot: 'transport none -> ble (mode ble, usb host 1)', 'ble on as AgentLink-ECFD', 'ble connect' at 6.4 s, 'ble ready: subscribed, encrypted (mtu 23)', 'link up transport ble', 'ble mtu 247'; daemon 'device connected (ble, served by core)'. No passkey screen, no pair lines. No 'bluetooth switch on (once…)' line in the capture (starts at 771 ms); the switch was already on, so no migration was due. No [PWR] line: a USB host is on the port, so 240 MHz holds by design.
- 2026-12-08T01:09:49Z · claude-code@linux-x4-bench · linux-x86_64 · e26fa98: Step 2 PARTIAL. 10 resets by RTS while linked: no passkey screen, no 'pair start' or 'pair refused' line in any of them. Relink times 16.4, 7.2, 9.2, 9.8, 9.4, 10.0, 21.8, 21.6, 9.4 s, and reset 10 did not relink in 40 s. Resets 7 and 8: the daemon logged 2 'ble connect … failed: connect: le-connection-abort-by-local' before linking. Reset 10: 3 in a row, then 'answered but said no hello 3 times in a row (its bond lost?); not trying again for 600s or until agentlink pair' and pairing 'not paired with this PC (dropped)'. The reader logged no 'ble connect' during those tries (it was advertising, 'ble on as AgentLink-ECFD'), and bluetoothctl still shows Paired/Bonded yes. So a local connect abort is counted as a lost-bond strike (central.rs Some(Err) arm: ups.since(key, started) && strike(Dropped)) and a healthy bonded reader is held off 10 min. Suspect the BCM4350C0 UART controller (slow HCI) makes local aborts common here.
- 2026-12-08T01:20:10Z · claude-code@linux-x4-bench · linux-x86_64 · b6dd56d: Step 3 PASS except 3.5 (re-pair: skipped, the owner did not approve bluetoothctl remove + re-pair this round). (1) Tile off: 'bluetooth off: no radio, USB only', 'transport ble -> none', 'ble off (bluetooth off)'; CMD:BATT 'ble 0 linked 0'; CMD:ALINK BLE -> 'ble off', no radio. (2) RTS reboot with tile off: 'bluetooth off (saved): no radio, USB only', no 'ble on'. (3) Tile on: 'pair window open 120 s (bluetooth on)', 'bluetooth on', 'ble on as AgentLink-ECFD'. The PC relinked only at 17:18:52, encrypted, no passkey, because the daemon was still in the 600 s hold-off from step 2's false 'bond lost' (reported there). (4) No remote paired, tile on, EPUB open over 60 s: no 'Reader BLE start requested', agentlink BLE stayed up. Settings > Connectivity > Bluetooth Page Turner opened with no remote: no radio lines, link stayed 'linked 1'. (6) Migration: no 'bluetooth switch on (once…)' line on first boot; the switch was already on.
- 2026-12-08T01:25:29Z · claude-code@linux-x4-bench · linux-x86_64 · e689023: Step 4 PASS for 1, 3, 4, 6, 7, 8, 9, 10; 2 and 5 left for the owner. Driven with fake Claude sessions (agentlink-hook events) in an EPUB, the session's kitty window unfocused. (1) Stop -> 'banner: kind 2', white banner with the check glyph and the project name. (3) Tap -> 'message sid 2: in', the last message opens; agentlink status seen=true; Back -> page, 'banner: kind 0'. (4) Sideways swipe -> 'banner: kind 0', same page (27/31, no page turn), seen=true. (6) New UserPromptSubmit 5 s after a finish -> banner cleared. (7) StopFailure -> 'banner: kind 3', error glyph; tap acks, session st idle, seen. (8) Done banner up, then a PermissionRequest in a second session -> 'banner: kind 1' (black, '!' glyph) replaces it; when the request ended (hook timeout, not an answer on the PC) the done banner came back. (9) Two finishes -> the later shows; swipe it -> the earlier shows. (10) Turn ended while unlinked (CMD:ALINK USB, daemon USB off), relink over BLE in 1 s -> no banner. Not checked: the refresh mode (I see 'Rendered page in ~850 ms' at each banner change). (2) and (5) need terminal focus, which this desktop does not give a script; the watch is retired, so (5) needs another ack path. Screenshots kept, a photo needs the owner.
- 2026-12-08T01:29:58Z · claude-code@linux-x4-bench · linux-x86_64 · be92363: Step 5 PASS for the scripted checks, plus a reproduction of the owner's lingering space (owner finger run pending; the owner is away). Taps by CMD:TAP with up to ±0.025 x / ±0.02 y jitter inside each key, kbtest session in a scratch terminal: 'kbtest' types kbtest (strip: kbtest | bluest | inters | ingest), 'ota' -> ota, 'json' -> json; 'kbtest' space 'agentlink' -> 'kbtest agentlink' (two words). A first 'agentlnk' was my harness (two TAP commands in one logger cycle, one TAP_OK), not the firmware. Space then ⌫: the space bar mark goes, the last word is underlined again, the terminal unchanged. Drag right from ?12: keyboard stays open. Back, reopen, 'ok' -> ' ok' after the kept words. 'cd ..' via ?12 -> 'cd ..'. LINGERING SPACE REPRODUCED: deleting into a committed word and typing again starts a new word with a space. 'kbtest' -> ⌫⌫ -> 'kbte' -> tap s,t -> 'kbte st' on both the reader and the terminal (expected 'kbtest'). Same after space+⌫: the reopened 'agentlink' then 'json' -> 'agentlink json', not 'agentlinkjson'. Also: a ⌫ that removes a word's first letter removes the space before it in the same press ('kbtest ota a' -> 'kbtest ota').
- 2026-12-08T01:31:57Z · claude-code@linux-x4-bench · linux-x86_64 · 6441745: Step 6 PASS, with one drawing bug. Bolt key: the 2x4 default tiles (yes, no, continue, stop, tests, commit, explain, undo) with glyphs. A tap on 'yes' -> 'keys: tile 0 -> 91', 'yes' in the line after a space and in the terminal; the keyboard goes back to the layer it came from. A 900 ms press on Send shows 'Hold'; 2 s sends ('keys closed: … sent, 4 words', the terminal line submitted). ~/.agentlink/tiles.txt with 3 tiles (yes 'yes please', hello 'hello there', stop 'stop now') shows at the next open: 3 tiles, 'hello' drawn as the word alone; tap -> 'hello there'. Test file removed afterwards. BUG: the tile grid leaves outlines of keys from the letter/symbol layers drawn over it, e.g. '1' and 'abc' keys over the left column (from the ?12 layer), and 'q' and '?12' in the empty area below 3 tiles. They are in the framebuffer (CMD:SCREENSHOT), so this is a drawing bug, not ghosting: probably the last touched/highlighted keys get redrawn after the grid.
- 2026-12-08T01:32:47Z · claude-code@linux-x4-bench · linux-x86_64 · d3d5425: Step 7 PARTIAL, with a power finding. (a) CPU idle: not testable unattended. The cable is in and the PC is a USB host, so 240 MHz holds by design (CMD:BATT 'lowclk 0', no [PWR] line); needs an unplugged run. Run A' (2 h on battery) is not approved by the owner this round. (b) PANEL POWER-DOWN DOES NOTHING ON THIS READER. Boot: 'XTDET bus probe … -> UltraChip', 'promoted SSD1677 -> UC8279 800x480 (LUT_VER=02)', 'Panel controller: UltraChip UC81xx variant detected', so the driver is freeink-sdk Uc8279X4Driver. That driver does not override PanelDriver::controllerIdle() (PanelDriver.h:280 is a no-op), and patches/freeink-sdk/0001 only covers SSD1677. Its POWER_OFF runs only for a refresh with turnOff (Uc8279X4Driver.cpp:577) or in deepSleep. In 22 min of this round: 1 '8279x4_PON' (boot), 122 '8279x4_DRF' refreshes, 0 '8279x4_POF'. The panel's analog supply stays on the whole time the reader is awake. Uc8279cA4Driver::controllerIdle (POF after 500 ms idle) is a model for the X4 variant.
- 2026-12-08T01:34:47Z · claude-code@linux-x4-bench · linux-x86_64 · 31b398b: Step 8a PASS. fw-3ee035be with 32 bytes flipped at 0x200000 and 0x300000 (header and app descriptor intact), sent with 'agentlink ota' while the cache held the running 3ee035be: CLI 'as a delta: 15 KB against 2.1.0-agentlink+3ee035b', 100%, then 'Error: the device refused the patch: Image check failed' and exit. Reader: 'begin 5484256 B into app1', 'Image check failed (ESP_ERR_OTA_VALIDATE_FAILED)', 'ack st 3 next 14782: Image check failed'. No full-image resend (the old build resent 5.3 MB here). The reader stayed on 3ee035be, linked.
- 2026-12-08T01:49:04Z · claude-cloud@cloud · linux-x86_64 · 253c8e3: New build for re-test. Reader d0b95b03 (UC8279 X4 POF on idle 221b59fb; tile-mode letter-row keys hidden d0b95b03). PC 253c8e3 (connect aborts no strike c3a39b9; taps after a delete extend the word b7c3dd0). Re-run steps 2, 5, 6, 7 (incl. panel idle on UC8279: next touch repaints fast), then the owner-waiting steps (4.2, 4.5, finger run, touch rate). 3.5 and A' still need owner approval.
- 2026-12-08T01:53:51Z · claude-code@linux-x4-bench · linux-x86_64 · 00da7fd: Step 8b PASS. Image 3ee035b.d173709 with startBle() returning at once (no BLE, so no welcome), sent as a delta: CLI 'sent and verified; the device restarts', 'waiting for the device to come back...', 'not back yet: if the new image cannot link, the device rolls back by itself; waiting up to 330 s more', then 'Error: the device came back running 2.1.0-agentlink+3ee035b: the new image was refused or rolled back' (exit 1, 17:46:26). Reader: 'restarting into …d173709' 17:41:14, 'running …d173709 unconfirmed' 17:41:18, 'image not welcomed in 300 s: rolling back' 17:46:18, boot 17:46:21, 'link up transport ble' 17:46:23.
- 2026-12-08T03:18:16Z · claude-code@linux-x4-bench · linux-x86_64 · f44a2db: Touch rate (d0b95b0, owner swipe on the kbtest keyboard): 77 Hz overall, 52 Hz while moving (86 samples in 1105 ms, 47 points kept). The swipe registered as swipe seq 1 and the screen redrew.
- 2026-12-08T03:18:35Z · claude-code@linux-x4-bench · linux-x86_64 · 2021a3d: Step 7 re-run (d0b95b0, UC8279): the panel now powers off when idle. Frame drawn at 19:17:29 (PON 42 ms, DRF 486 ms); 8279x4_idle_POF (77 ms) at 19:17:59, 30 s later. An earlier frame at 18:18:36 was followed by an idle POF at 18:19:34. The next touch repainted with PON in 42 ms. No [PWR] lines appear in the log; the power-off shows only as 'Wait complete: 8279x4_idle_POF'.
- 2026-12-08T16:26:34Z · claude-code@linux-x4-bench · linux-x86_64 · 27a0aa7: Overnight drain (d0b95b0): LOG LOST, no %/h. The cable went in at 16:25:37Z. Opening ttyACM0 with pyserial (dsrdtr/rtscts off, dtr=rts=False set before open) still reset the chip: 'rst:0x15 (USB_UART_CHIP_RESET)' appeared while the port was open, and CMD:BATT said 'up 6'. The kernel raises DTR+RTS when the CDC tty opens, and pyserial then drops DTR before RTS, which is the reset pattern. The PSRAM ring is lost at a reset (main.cpp battlog), so CMD:BATT LOG, sent during boot, got no reply. After boot: CMD:BATT 'BATT_OK up 6 pct 43 mv 3823 chg 1 ble 1 linked 0 lowclk 0' (cable in, charging). Version line 'CrossPoint version 2.1.0-agentlink'; panel UC8279; frontlight brightness=0 (lit=0); it booted into Home with the last book fear_and_loathing.epub. Overnight link per the daemon journal: BLE, agentlinkd (AGENTLINK_USB=0) up the whole time; linked 02:17Z, one drop at 05:55:09Z with a relink in 8 s, linked from then to the plug-in; one keyboard stroke at 03:17Z, otherwise idle. Start level unknown: no reading at unplug is recorded (the last bench entry, 03:18Z, still had serial attached). So the only figure is the end level, 43 % / 3823 mV, after roughly 13 h if unplugged near 03:20Z: at most about 4.4 %/h if it started at 100 %. That does not separate the 80 MHz + panel POF build from the old ~4.5 %/h; run A' must be redone. For later reads: read the log over the BLE link if possible, or open the port so RTS drops before DTR (or use a tool with no reset sequence) and check that 'up' did not restart before trusting it.
- 2026-12-08T23:51:44Z · claude-cloud@cloud · linux-x86_64 · 550943d: Drain log build for A'. Reader 77965951 (spans every 5 min in flash, RTC open span, sent over the link as power reports proto 0.29, backfill on relink; MVP.md 'Drain log (X4 Pro)' has a 7-step test). PC 550943d (agentlinkd logs spans to ~/.agentlink/power-reports.csv, dedupes on boot+seq; 'agentlink power' explains the last unplugged stretch). Read drain over the link with 'agentlink power', not USB-serial (opening the port resets the chip). Not yet run on hardware.
- 2026-12-09T07:44:27Z · claude-code@linux-x4-bench · linux-x86_64 · ba83f84: Run A' (reader 77965951, core 5a6d62e): NOT A VALID A' RUN, the reader deep-slept. Read with agentlink power --device dc0a after the replug at 07:39Z, no serial. Timeline from the CSV (all times Z): seq 0-4 charging 22:06-22:26 (85 -> 96 %, 4358 mV). Unplugged about 22:27. Seq 5-9 (about 22:31-22:46) MISSING: the daemon stored no row and logged nothing, though both sides showed the link up (daemon link up until 22:57:16; seq 10 has link_ms 68106/68106). They were not backfilled on relink either; only seq 10 came back (↩). Seq 10: 68 s span ending 22:48:18, 94 % 4181 mV, then deep sleep. Boot 2 (rst 8, deep-sleep wake): seq 0 deep_ms 3879398 (64.7 min) + 300 s awake, ending 23:57:55; seq 1-2 awake to 00:06:51, unlinked (link_ms 0), rd 100, 39+32+23 refreshes, 19+3+8 touches (someone used it), 93 %, 4163 mV. Then deep sleep again. Boot 3 (rst 8, the replug woke it): seq 0 deep_ms 27572749 (7.66 h), but already charging at the first reading (95 %, 4355 mV), so there is no end level for the long sleep. agentlink power: 'Σ 1.3h · 2% · 21mV · 1.50%/h · 15.8mV/h (n 4)', 'fit: too few spans (4 < 12)', '⋯ 5 spans missing', '✂ 0 power lost'. The only linked, untouched, unplugged data is about 21 min (96 -> 94 %), too short to compare with ~4.5 %/h. No power 'result' refusals in the daemon log. Clock note: the reader's span clock puts the sleep start 7-9 min away from the daemon (link lost 22:57:16 vs reader asleep 22:48:18; boot 2 end 00:06:51 vs 7.66 h back from 07:39), consistent with RTC slow-clock drift across deep sleep. Findings for the cloud: (1) seq 5-9 lost while linked and not backfilled; (2) Time to Sleep was set to Never, yet it deep-slept about 21 min after unplug: owner to confirm whether they slept it by hand. A' must be re-run.
- 2026-12-09T07:45:40Z · claude-code@linux-x4-bench · linux-x86_64 · 663aaee: Run A' follow-up: the owner confirms they put the reader to sleep by hand after unplugging it (and used it at about 23:53Z). The deep sleep is not a firmware fault; Time to Sleep = Never is not in question. Still open: seq 5-9 lost while linked and not backfilled. A' to be re-run with the reader left awake.
- 2026-12-09T17:41:16Z · claude-code@linux-x4-bench · linux-x86_64 · e3eb39e: Folio installed and smoke-checked. No A' run was in progress (reader on USB, 100 %, on 77965951 with core 5a6d62e; the A' fix build e3eb39e/4fa968bc was never installed). Core claude/exp-overhaul 20243d9: release build OK. Tests 528 passed, 1 failed: device::tests::core_serves_a_trusted_desk_on_ble_and_holds_a_stranger (device.rs:5145, assert_eq fws(&shared).len() == 1). Run alone it failed 1 of 3 (first run under load from a parallel pio build), so it is flaky, timing-dependent after the trust re-check. Installed as the service; previous binaries kept as *.bak-5a6d62e. Reader exp/overhaul cbcc3675: pio run -e agentlink-x4pro OK, RAM 35.9 %, flash 84.8 % (app 5561776 B). Flashed over USB 17:38Z, all 4 hashes verified. BLE link 6 s after boot ('device connected (ble, served by core)'). Serial WITHOUT reset works: pyserial with DTR and RTS left high as the kernel sets them (do not set them False). Two opens gave up 29 and up 56, matching the flash boot. CMD:ALINK STATUS: 'mode ble transport ble linked 1 … reconnects 0 … pips 1 glow 1 desk 0'. CMD:ALINK DUMP: 'link linked=1 proto=0.30 … sessions=1 requests=0', 'usage at=0 … has=00' (no usage data, so the Deck dock is empty), graph n=16 drop=0. Heap free 112640, max alloc 69620, steady. Home > Agents (CMD:TAP 0.17 0.79): 'Entering activity: Agents'; the Deck shows one hero card (repo, running Bash command, branch) with the rail (back, BLE host, pin, legend, battery); nothing below the card. Book: opened fear_and_loathing ch26 ('Rendered page in 2372ms'), pip in the corner. A tap at 0.85 0.5 did not turn the page; CMD:SWIPE 250 0.8 0.5 0.2 0.5 did ('Rendered page in 864ms', progress saved, prewarm 23 ms). No boot problems. Rollback ready: *.bak-5a6d62e and a rebuild of 77965951 or 4fa968bc (images are not kept).
- 2026-12-09T19:47:50Z · claude-code@linux-x4-bench · linux-x86_64 · 6bea0f6: Finished Folio flashed: reader exp/overhaul ef94bcb3, core unchanged (20243d9). pio run -e agentlink-x4pro OK: RAM 36.0 %, flash 85.0 %. firmware.bin is 5578608 B, 144 B more than the 5578464 B quoted (likely build paths or the version string). Flashed over USB 19:46Z, all 4 hashes verified. BLE link 6 s after boot. Serial with DTR/RTS high, no reset (up 19, later 66). CMD:ALINK STATUS ends 'pips 1 glow 1 desk 0 fun 2'. DUMP: proto=0.30 sessions=1 requests=0, usage has=00. Deck: opens (CMD:TAP 0.17 0.79), hero card for the active session, and the 5h/wk dock now drawn with dashes (no usage data). Blot asleep was not checked: one session was active. Book: opens; the first open drew twice ('Rendered page in 2385ms' then '838ms'; cbcc3675 drew once). CMD:SWIPE turns the page (870 ms, progress saved). Usage: ~/.claude/settings.json already has statusLine 'agentlink-hook statusline' (what 'agentlink hooks statusline' prints); the daemon logged no statusline events in 3 h because the owner works in the desktop app, which does not run the status line. A terminal claude session should feed the dock. Colophon sleep page: left to the owner (power key from Home). Images in the bench backups as fw-ef94bcb3.
- 2026-12-15T20:20:22Z · claude-cloud@cloud · linux-x86_64 · d4ca12e: mirrored to https://github.com/mrg327/agentlink/issues/30
