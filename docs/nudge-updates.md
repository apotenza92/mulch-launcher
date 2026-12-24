# Nudge updates — plan

## Done: pinned games (local)

- Pin a game from the pin button on its poster. Pinned games show first.
- While MulchLauncher runs, `src/updates.rs` checks each
  pinned game every minute. The pin button's tooltip shows the status. The
  tile shows a pill when an update runs or waits.
- Rules for changes to launcher settings:
  - MulchLauncher changes a setting only while that launcher is closed. It
    takes a new process list just before each write, and finds the launcher
    by its program names (for example `EpicGamesLauncher.exe`, `upc.exe`,
    `Battle.net.exe` and the Blizzard `Agent.exe`, `steam.exe`). If the
    process list fails, or a name is not certain, the launcher counts as running.
  - Each change is an edit of one value, written through a temporary file
    that is flushed to the disk. The earlier value goes in a backup file in
    the data folder, written the same way.
  - If a backup file is there but can't be read, MulchLauncher changes
    nothing for that launcher and leaves the file as it is.
  - A pinned game that a scan doesn't find keeps its settings: nothing is
    changed or put back for it, and its return is not a new pin.
  - Unpinning puts the earlier value back when the launcher next closes.
    MulchLauncher doesn't restart a launcher for that. A backup entry goes
    only after the write that puts the value back worked.
- MulchLauncher starts or restarts no launcher while the user is in a
  full-screen app or game (Windows' `SHQueryUserNotificationState` must say
  that the user accepts notifications; an error counts as busy), or while
  a pinned game runs. A game whose path Windows hides counts by its program
  name (Epic: `LaunchExecutable`; Xbox: the package manifest's programs).
- Steam: sets "High priority" (`AutoUpdateBehavior` = 2) and keeps Steam
  running with `-silent`. To write the setting, it closes Steam, but only
  when no Steam game runs, no pinned game downloads, no Steam window is open,
  and at most once each 10 minutes (`steam-auto-update.json`). A write that
  failed, or that Steam undid, gets no Steam restart for 6 hours. Steam
  gets the same start back-off as the other launchers.
- Epic, EA, Ubisoft, GOG, Battle.net and Rockstar: keeps the launcher
  running and minimises its windows (only windows of the launcher's own
  programs, never a game window). Epic starts with
  `-silent -launchcontext=boot`, the EA app with `-silent`, and GOG Galaxy
  with `/launchViaAutoStart`. The EA background service alone does not
  count as a running EA app. A launcher that closes again within 2 minutes
  after a start waits twice as long before the next start (10 minutes, then
  20, 40 and so on, up to 6 hours).
- Epic (`%LOCALAPPDATA%\EpicGamesLauncher\Saved\Config\WindowsEditor\GameUserSettings.ini`,
  backup `epic-auto-update.json`):
  - Changes go to one `[<account>_Settings]` section: the one that holds
    the game's `_AutoUpdate` key, else the first. Duplicate lines stay.
  - Turns on the game's own "Auto update"
    (`<namespace>:<item>:<app>_AutoUpdate`).
  - Sets `Allow_RetryCanceledUpdates=True`, and `Allow_AutoUpdate=True` if
    that key is there and is `False`. These go back when no Epic game is pinned.
  - `taskkill /IM` only hides Epic in the tray (tested on 2026-11-26, Epic
    20.3.10). So the settings above are written only when Epic is fully
    closed: after the user quits it, or from the restart prompt that shows
    when a game is pinned with its auto update off. The prompt closes Epic
    by force, only while no Epic game runs and Epic downloads nothing.
    Tested on 2026-11-28. An earlier automatic restart after each new pin
    never closed Epic and is removed.
  - While Epic updates or repairs a game, it moves the game's `.item` into
    `Manifests\Pending` and marks the install incomplete. Both folders are
    read, and an incomplete install whose program is on disk stays in the
    library.
  - Status "Updating": the `.item`
    file's pending manifest exists, its staging folder changed in the last
    10 minutes, a `DownloadState_<account>.json` names the game, or the
    install is incomplete. The percent is the staging folder size against
    the install size.
  - Else: "Updated N days ago", from `_LastUpdated` in
    `[<account>_DownloadHistory]`.
- Battle.net:
  - Status "Update waiting": the game folder's `.build.info` (or its
    `.product.db`) against
    `https://<region>.version.battle.net/<product>/versions`. MulchLauncher
    asks every 30 minutes per game, on a thread of its own, with a 10 s limit.
    Tested on 2026-11-28 with Hearthstone: a changed build key in the game's
    `.product.db` showed "Update waiting".
  - Sets `AutoUpdate` from `"false"` to `"true"` in
    `%APPDATA%\Battle.net\Battle.net.config` while Battle.net is closed. In
    Battle.net 2.53, Settings > Downloads > Automatic updates > "Never" for a
    game writes `"AutoUpdate": "false"` and `"DownloadAllUpdates": "false"`
    (tested on 2026-11-28). With Battle.net running, the restart prompt
    offers to restart it.
  - The Agent's local API is not used: it refuses programs that Blizzard
    did not sign.
- EA app: status from the last `sendInstallStatus` line in
  `EADesktopVerbose.log` (update waiting, updating), read one line at a
  time. If only the rotated-out `.bak` log has a line for the game, the
  state counts as unknown. If the last `auto_games_update` value in its
  settings log is `false`, the tooltip tells the user to turn on automatic
  game updates. MulchLauncher keeps only those lines (other lines can hold
  a token) and writes no EA file.
- Ubisoft: the backup goes only when the value is known (when the file can't
  be read, it stays). It turns on `autoPatching: enabled` in
  `%LOCALAPPDATA%\Ubisoft Game Launcher\settings.yaml` (one line, backup
  `ubisoft-auto-update.json`). No file shows the update state of a game.
- GOG: status "Update waiting" when `buildId` in `goggame-<id>.info` is an
  older public build on the main branch in
  `https://content-system.gog.com/products/<id>/os/windows/builds?generation=2`
  (asked every 30 minutes, 10 s limit). A build that the list doesn't have
  gives no answer. No settings change.
- Rockstar: status from the last `[titlestorage] Installed titles:` table in
  `<Documents>\Rockstar Games\Launcher\launcher.log` (`Needs update`). The
  launcher writes this table when it starts, so the tooltip says "at the
  last Rockstar Games start". No settings change.
- Xbox: the Microsoft Store updates it. Its install queue
  (`AppInstallManager.AppInstallItems`) shows the progress. MulchLauncher
  also asks the Store to update the game every 6 hours. A test on 2026-11-26 showed that
  the Store accepts this call from a desktop app with no special capability.
  In a second test on the same day, pinning Microsoft Solitaire Collection
  updated it from 4.27.9181.0 to 4.28.11180.0 (dev build, not packaged). A
  packaged Store build is not tested yet
  (`UpdateAppByPackageFamilyNameAsync`, with a 30 s limit for the answer).
  It restarts an item only when it is ready to download, never one that
  the user, a metered network or a low battery paused. If the Store answers
  "access denied", MulchLauncher stops asking until it restarts.
- Closing the window exits MulchLauncher. Minimize it to keep checking for updates.
  Start with Windows opens the window at sign-in and is off by default.
- Pinning an installed game prevents automatic sleep while MulchLauncher is
  open or minimized, even between updates. The screen can turn off. Unpin
  the last installed game or close MulchLauncher to allow sleep again.

## Tested and rejected: pressing "Update" with UI Automation

Tested in November 2026 on the installed launchers:

| Launcher | What UI Automation sees |
|---|---|
| Epic | Only the window (`UnrealWindow`). Epic draws its pages itself. |
| Battle.net | Only an empty "Chrome Legacy Window" pane. CEF keeps accessibility off. `--force-renderer-accessibility` does not reach its page processes. |
| EA app | Only the title bar buttons. |
| Ubisoft Connect, Rockstar | Nothing (start-up windows only). |

No launcher shows its game buttons to UI Automation. Thus MulchLauncher
cannot press "Update" without moving the real mouse. Instead, it uses each
launcher's own auto-update setting and keeps the launcher running.

Not done: the per-game auto-update settings of EA and Ubisoft (nobody found
where they are kept), and a way to make GOG or Rockstar check now.

The rest of this plan is not done yet.

**Goal:** you get one free evening. When you sit down, the game is already
updated. A "nudge" tells your PC to update one game, or every game, ahead of
time. You can send it from the PC itself or, more usefully, from your phone
at lunchtime.

## User stories

1. *"Update Helldivers before tonight."* From my phone, I tap the game, and my
   PC updates it while I'm at work.
2. *"Update everything."* One button, every platform.
3. *"I want this one first."* One priority list across Steam, Epic, Xbox and
   the rest.
4. *"Is it ready?"* My phone shows Ready, Updating 63% or Waiting.
5. *Later:* group game nights. Everyone's PC pre-updates the game the group is
   playing.

## Building blocks

### 1. Knowing whether a game needs an update

| Platform | Local signal | Confidence |
|---|---|---|
| Steam | `appmanifest_<id>.acf`: `StateFlags` bits (2 = update required, 4 = fully installed, 1024 = update started, 1048576 = downloading) plus `BytesToDownload` / `BytesDownloaded` for progress | High (well known; verify bit values in the prototype) |
| Xbox / Store | `Windows.ApplicationModel.Store.Preview.InstallControl.AppInstallManager`: `SearchForUpdatesAsync(productId)` and `AppInstallItem` progress | Medium. It may need capabilities an unpackaged app doesn't have; prototype first |
| Epic | Manifest `AppVersionString` compared with the launcher's catalogue cache | Low. Likely "launch Epic and let it update" |
| Ubisoft, EA, Battle.net, Rockstar | No reliable local signal found yet | Low. Best effort (see below) |

### 2. Triggering the update

- **Steam:**
  - Make sure Steam is running (silently: `steam.exe -silent`).
  - Set the game's `AutoUpdateBehavior` to "high priority" in its `.acf`
    (written while Steam isn't running, or Steam overwrites it).
  - Steam then schedules the update immediately.
  - Lower-priority games get "only update when launched" for the duration, so
    the top game gets the bandwidth. Restore the user's original values
    afterwards (keep a backup of what we changed).
  - Steam's own drag-to-reorder queue has no public API. Its internal
    JavaScript (`SteamClient.Downloads`, used by Millennium and Decky) breaks
    with Steam updates, so don't build on it.
- **Xbox / Store:** `AppInstallManager.StartProductInstallAsync` /
  `UpdateAppByPackageFamilyNameAsync` if the prototype shows we're allowed.
  Otherwise open the Store's Downloads page (`ms-windows-store://downloadsandupdates`).
- **Everyone else:** start the launcher minimised. Ubisoft, EA, Battle.net and
  Epic all auto-update installed games while running. For "is it done?",
  watch the game folder's size and launcher process network activity until
  they're quiet for N minutes. Label these "best effort" in the UI.

### 3. Cross-platform priority queue

- A single ordered list in MulchLauncher: drag games up and down.
- Only one platform downloads at a time. Work through the list top to bottom,
  starting the next platform when the previous finishes (or after a timeout),
  so the top game is never fighting another launcher for bandwidth.
- Within Steam, enforce order with `AutoUpdateBehavior` as above.

### 4. Keeping the PC awake

- While a nudge is running: `SetThreadExecutionState(ES_CONTINUOUS |
  ES_SYSTEM_REQUIRED)`, released as soon as the queue finishes. Never keep the
  PC awake indefinitely.
- If the PC is asleep, a phone message can't wake it. Use Windows **wake
  timers** instead: the user picks check-in times (for example weekdays
  5pm). Mulch registers a waitable timer with resume
  (`CreateWaitableTimer` + `SetWaitableTimer(..., fResume = TRUE)`), or a
  Task Scheduler task with "Wake the computer to run this task".
- On wake: fetch pending nudges, run them, then let Windows sleep again.
- Setup checks that wake timers are allowed (`powercfg /waketimers`, plus the
  power plan's "Allow wake timers") and offers to fix that.
- **Optional, advanced:** Wake-on-LAN from another always-on device on the same
  network (router, NAS, Pi). It's not needed for the basic feature.

### 5. Phone → PC with nothing to host

- **Relay:** [ntfy](https://ntfy.sh). It's free, open source and HTTP-based.
  - The PC subscribes to a random, unguessable topic.
  - The phone publishes to it.
  - ntfy caches messages (12 hours by default), so a nudge sent while the PC
    sleeps is picked up on the next wake.
  - Self-hostable later if needed.
- **Remote:** a static web page, served free from GitHub Pages, so there's no
  server of ours. The user opens it once on the phone and taps "Add to Home
  Screen", and it behaves like an app.
- **Pairing:** MulchLauncher shows a QR code. Scanning it opens the remote
  with the topic and a 256-bit key in the URL *fragment* (`#...`), which never
  leaves the phone.
- **Privacy:** everything is end-to-end encrypted with that key
  (XChaCha20-Poly1305), so ntfy only ever sees ciphertext.
  - The PC publishes its game list and live status on a second topic.
  - The phone shows your real games and progress.
- **Commands:** `nudge {game_id}`, `nudge_all`, `set_priority [...]`,
  `cancel`. Each carries a timestamp and nonce, and the PC rejects replays.
- **Rejected alternatives:**
  - Email/IMAP: OAuth setup is painful.
  - WhatsApp: needs a Business API account and a server.
  - SMS: costs money.
  - Discord/Telegram bots: each user would need their own bot token.

### 6. Group game nights (later)

- A group is just a shared ntfy topic plus a key, joined by QR code or link.
- "Game night: Helldivers 2, Friday 8pm" makes every member's Mulch queue that
  game, if it's installed, for its next wake/check-in before 8pm. Each PC
  reports Ready or Updating back to the group.

## Milestones

1. **Steam nudge, local.**
   - "Update now" and "Update all" in the tile menu.
   - Keep the PC awake until the downloads finish.
   - Progress shown from the `.acf` files.
2. **Priority queue** across Steam (`AutoUpdateBehavior`) and best-effort
   launchers.
3. **Phone remote:** QR pairing, ntfy relay, encrypted messages, static PWA.
4. **Wake timers:** scheduled check-ins, plus the setup step to allow wake
   timers.
5. **Xbox / Store:** after the `AppInstallManager` prototype.
6. **Group game nights.**

## Open questions / prototypes first

- Steam: does changing `AutoUpdateBehavior` while Steam is closed reliably
  make it start updating that game on launch? Is a Steam restart acceptable
  if Steam was already running?
- Store: which `AppInstallManager` calls work from an unpackaged app?
- Does ntfy.sh's free tier rate-limit a few dozen messages a day per user?
  (Expected fine.)
- Battery laptops: never wake on battery, only on AC.
