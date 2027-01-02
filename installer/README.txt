ECHO BETA V62
=============

Echo quietly keeps the last 15 minutes of your screen and sound in the
background, so you can save a great moment after it happens.

HOW TO USE
----------
When Echo starts, a notice in the top-right corner says "Echo is capturing".
Press Ctrl+Alt+C at any time. A menu slides up from the bottom of the screen.

On the left, LATEST shows your newest video or screenshot, and SEE ALL
shows every one of them.
In the middle, CREATE has:

  - Take screenshot ........ the screen as it was when you pressed the keys
  - Save recent gameplay ... pick 15s, 30s, 1m, 2m, 5m or 15m
  - Start new recording .... press Ctrl+Alt+C again and choose Stop to finish
  - Open captures .......... opens your videos and screenshots

On the right, the GEAR opens Settings.

Echo also has an icon in the system tray (by the clock, maybe under the ^ arrow).
Click it to open the menu; right-click it to open your captures folder,
Settings, check for updates, see what's new in your version, or quit Echo. Quitting during a recording saves the recording first,
and a clip that's still saving is finished before Echo closes.

Arrow keys (or A/D) move, Enter selects, Esc goes back. The mouse works too.
A small notice in the top-right corner confirms each capture (click it to show
the file in its folder).

A FOLDER FOR EACH GAME
----------------------
Echo saves each capture inside a folder named after the game you're playing,
e.g. "...\Videos\Echo\<game name>\". It reads the name from the game itself.
If that game already has a folder there, Echo adds to it, even if the name is
written a little differently. Turn this off in Settings > Saving.

YOUR CAPTURES
-------------
"Latest" (left of the menu) shows your newest video or screenshot from your save
folders and their game folders. Pick it and
it opens big in the middle of the screen
with sound. Underneath you get:

  - Edit ............ trim, cut, crop, change the volume or speed, or save a
                      frame as a picture. In Volume you can mute your voice
                      or your PC's sound, or only a part of it (new clips
                      with your microphone on). Then pick "Save a copy" (your
                      original is kept) or "Replace original" (the original
                      goes to the Recycle Bin).
                      For a screenshot: crop it, or blur a part.
  - Copy ............ screenshots only: puts the picture on the clipboard.
  - Delete .......... asks first, then moves it to the Recycle Bin.
  - Show in folder

Click the title to rename the file.

In the big preview, videos play with sound. Click the video (or press Space) to
pause; move the mouse to show the controls: time, a progress bar you can click
to jump, and a volume slider (the mouse wheel changes the volume too). The < >
arrows beside the preview (or Up/Down) go through all your photos and videos.

SOUND AND VOICE CHAT
--------------------
Game sound includes everything you hear: the game AND your friends in voice chat
(any voice chat app or in-game chat), from whichever speakers or headset
they play on. Switch it off in Settings > Sound if you want silent clips.

Your own voice is separate: turn on "Record my microphone" in Settings > Sound.
It is off by default, so your mic never ends up in a clip by accident.
"Which one" picks the mic to record, and the "Level" bar shows if it hears you
(talk and watch it move). If it stays empty, the mic may be muted, or try another
mic from the list. "Volume" sets how loud you are, and "Test your mic" lets you
hear how you'll sound. With "Keep my voice separate" on, you can change or mute
your voice later in Edit.
Let friends know if you share clips with their voices.

SETTINGS (the gear)
-------------------
Settings has tabs along the top: Shortcuts, Saving, Video, Sound, Look and
System. Click a tab, or press Tab (Shift+Tab goes back). The arrow keys move and
change values, Enter edits. You can set:
the menu shortcut, instant clip and screenshot shortcuts, the folder where
videos and screenshots are saved, how far back Echo keeps (5 to 30 minutes), video
quality, resolution (your screen's own size, or smaller: 1440p, 1080p, 720p),
frame rate, which screen to record, game sound, your microphone
(on/off, which one and how loud) and starting with Windows. Changes are saved when you leave Settings.

GOOD TO KNOW
------------
- Only while gaming: in Settings > Saving, "Capture in the background" can be
  "Always" or "Only while gaming". Only while gaming, Echo keeps recent
  gameplay just while a game is in front (it starts within about 2 seconds)
  and stops 30 seconds after you leave it, emptying its temporary space.
  Browsers, video players and Discord never count. If Echo guesses wrong
  about an app, open the tray menu right after using it and pick
  "Count ... as a game" or "Don't count ... as a game". Screenshots and
  recordings work any time.
- Updates: when a new version of Echo is out, a notice appears in the top-right
  corner (after "Echo is capturing"). Click it to see what's new, then click
  "Update now": Echo downloads the update, installs it and starts again by
  itself in a few seconds. Your settings and captures are kept. Missed the
  notice? Right-click the tray icon > "Check for updates", or use the "Check
  now" button in Settings > System. Echo also checks
  once a day; turn that off in Settings > System. To see what changed in the
  version you have, right-click the tray icon > "What's new" (or Settings >
  System > What's new).
- Looks: Settings > Look changes how the menu, Settings, notices and tray menu
  look. Click a preview to pick one: Classic, Midnight, Neon, Sunset, Forest, Light,
  Aero, Aero Night, Forest Glass, Abyss, Bio, Storm, DORFic,
  Eco or Aurora.
- Saving to an external drive? If it isn't connected when you save, Echo saves on
  this PC instead (Videos\Echo) and says so, so nothing is lost.
- Works with windowed and borderless games. In exclusive fullscreen the menu may
  not draw over the game, but saving still works: set an instant clip shortcut
  in Settings to save without opening the menu.
- Uses your graphics card's video encoder (NVIDIA, AMD or Intel) when it can, so
  games barely slow down. Without one it falls back to the processor.
- Keeping 15 minutes uses up to about 5.6 GB of temporary disk space (shown in
  Settings for other lengths). It's deleted when Echo quits.
- If a game runs as administrator, the shortcuts only work if Echo does too.
- Requires Windows 10 (version 2004 or newer) or Windows 11, 64-bit.

UNINSTALL
---------
Settings > Apps > Installed apps > Echo > Uninstall. Your saved videos and
screenshots are kept.

THIRD-PARTY SOFTWARE
--------------------
Echo includes FFmpeg 9.0.2 (https://ffmpeg.org), the 64-bit "full" Windows
build from https://www.gyan.dev/ffmpeg/builds/, licensed under the GNU GPL
version 3 (see ffmpeg-LICENSE.txt). Source code for that exact version:
https://github.com/FFmpeg/FFmpeg/commit/946fcce07b
