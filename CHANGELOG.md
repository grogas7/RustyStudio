# Changelog

What has changed in each version of RustyStudio, for its users. Until version 0.5.0, it was called TrackRust.

## 0.9.0 (2027-01-02)

Plugins that delay the sound do not put tracks out of time any more, and automation of their parameters is smooth. There
is an installer for Windows, but no package for macOS yet.

### New

- **RustyStudio makes up for the delay of plugins.** Every track, send and bus waits for the one whose plugins take the
  longest, so that everything is heard at the same time. That goes for effects and instruments, on tracks and on buses,
  up to 250 ms. If plugins take longer than that, there is a warning.
- **Delays can change while playing**, such as with a setting for the quality of a plugin. The track in question fades out
  for a moment and comes back in time, and all others go on. CLAP plugins that ask for a restart because of that get it.
- **Refresh latency** (⟲) in the panel **Plugins** restarts a plugin and asks it for its delay again, for those that do
  not tell when it changes.
- **Automation of plugins is exact to 32 samples.** Until now, each parameter changed once per block of audio, which could
  be heard as small steps in fast curves. CLAP and VST3 plugins get the samples that the values are for. Those that do
  not make use of it sound as before.
- **Dragging a slider of a plugin is smooth** as well: the value moves gradually within a block instead of in jumps.

### Changed

- **The latency at the top right is the total now**: that of the audio device and that of the plugins. The window with the
  audio settings shows both, and each card in the panel **Plugins** has the delay of the plugin and of its track or bus.
- **A bypassed plugin keeps its delay**, so that nothing moves when you turn it on and off. Until now, the delay was gone
  while it was bypassed.
- Automation of faders follows the sound. Behind a plugin with a delay, it was early until now.
- The synthesizer and the sampler follow curves within a block, so that short peaks are not lost.

### What to know before you start

- **What you hear of yourself while recording waits as well.** If plugins anywhere in the project have a delay, unload
  them for the recording, or listen through your audio interface.
- **If you play along to a mix that waits for plugins, your recording is late by that time.** Recordings are placed as
  before. Add the latency of the plugins to the input latency compensation with *Manual*.
- Changes of parameters in the own window of a plugin are not recorded, as before.

## 0.8.1 (2027-01-02)

New versions are offered with every start. There is an installer for Windows, but no package for macOS yet.

### Changed

- **RustyStudio looks for a new version whenever it starts.** Until now, it did so only once in 24 hours, and "Check for
  Updates…" made it wait for another 24 hours. So a new version could take a day to be offered.
- **Remind me later** offers the new version again with the next start. **Skip this version** still never mentions it
  again, and the check at the start can still be turned off in **Settings**, **General**.

### What to know before you start

- Versions up to 0.8.0 still wait for 24 hours after the last answer. To get this version at once, use **Check for
  Updates…** in the Help menu.

## 0.8.0 (2027-01-02)

Automation can be recorded by moving a fader, and undo covers the mixer, plugins and instruments. There is an installer
for Windows, but no package for macOS yet.

### New

- **Record automation while playing.** Every lane has a mode, in its header below the name of the parameter:
  - **Touch** records a fader or slider while you drag it. The curve takes over again when you let go.
  - **Latch** records from the first movement on, until playback stops.
  - **Write** records all the time, even if nobody moves anything, and replaces what was there.
  - **Read** follows the curve as before, and **Off** ignores it.
- This works for the gain and pan of tracks and buses, the level of sends, the gain of the master, and all parameters of
  effects and instruments.
- **Parameters without a lane get one as soon as you move them**, if you choose Touch, Latch or Write next to
  **Automation** in the bar at the bottom. New lanes get this mode as well.
- While something is recorded, its lane turns red and its control has a red outline. You hear what you do, not the
  old curve.
- A recorded movement becomes as few points as possible, so that the curve can still be edited by hand.
- **Undo covers the mixer now**: gain, pan, mute, solo and the input source of tracks, buses and sends with everything
  that belongs to them, the gain and the limiter of the master.
- **Undo covers plugins and instruments now**: loading, unloading, moving and bypassing effects, choosing and removing
  instruments, loading and clearing a sample, and all parameters. A plugin that was unloaded comes back exactly as it was,
  with its automation.

### Changed

- **Each drag of a fader, slider or number is one step to undo.** So is the reset with a double-click, and the automation
  that was recorded with one drag, or during one playback with Latch and Write.
- "Insert new MIDI clip" and the instrument that it brings along are one step. Undoing it removes both.
- "Reset to defaults" in the window of an instrument is one step as well.
- A number that you type for a gain or a parameter only takes effect with Enter, or when you click somewhere else. Until
  now, it did so with every key.
- The switch **On** and **Off** of a lane has become its mode. **Clear** keeps the mode of a lane that can be recorded.

### What to know before you start

- **Write mode replaces automation as soon as you press Play**, also in a project that was saved like that. Ctrl+Z brings
  back what was there.
- What you change in the own window of a plugin is not recorded, and cannot be undone. Use the sliders in the panel
  **Plugins**, or in the window of the instrument.
- Arming a track and hearing its input cannot be undone. Undoing something else must not turn on a microphone.
- Plugins that were unloaded stay in memory as long as you can bring them back, at most 16 of them. Beyond that, RustyStudio
  loads the oldest ones again when you need them.
- Versions from 0.4.0 on can open projects of this one. For them, a lane that is set to Touch, Latch or Write is just on.

## 0.7.1 (2027-01-01)

Looking for updates works in networks with many users as well. There is an installer for Windows, but no package for
macOS yet.

### Fixed

- **Checking for updates no longer runs into the limit of GitHub for requests from one network.** RustyStudio now asks
  for the page of the latest release (`releases/latest`), and GitHub redirects it to the newest version. There is no such
  limit for that. The API of GitHub, which has the limit, is only asked if this does not work, or for what is new in a
  version that is offered.
- If the limit is reached nevertheless, the message is clearer: it says that the next check happens automatically, and
  that you can try again in about an hour.

### What to know before you start

- Versions up to 0.7.0 still look for updates in the old way. If they report too many requests, try again in an hour, or
  download the installer from the page of the release.

## 0.7.0 (2027-01-01)

A Welcome page to begin with, and an editor for the colours of the whole window. There is an installer for Windows, but
no package for macOS yet.

### New

- **The Welcome page** has the recent projects, buttons for a new project, an existing one and the edit, and all
  settings of the audio device. The list shows when each project was last changed. Click one to open it.
- **The colour scheme can be chosen on the Welcome page**: the moon is for a dark window, the sun for a light one, and the
  palette opens the editor for your own colours.
- **An editor for the colour scheme**, in **Settings**, **Appearance**, **Show editor…**. It has sliders for hue,
  saturation, background, highlights and vividness, two accent colours, and 16 colours for tracks. The whole window
  follows at once, and the scheme is there again after a restart.
- **Colour schemes can be saved to files and loaded again**, as `.rustyscheme`.
- **A fourth scheme: High Contrast**, in black with yellow and blue accents.

### Changed

- **Recent projects stay on the list when their files are gone**, and are marked as missing. Until now they disappeared
  without a word. The × in their row, or a right-click, removes them.
- After opening a project on the pages Welcome and Projects, RustyStudio shows the edit.
- There are 16 colours for tracks instead of 8, and they follow the colour scheme. Tracks that are next to each other get
  colours that are far apart.
- Waveform Dark and Light look almost as before. In Midnight Blue, faders and ticks are green now, as in the others.
- Black text is used on bright accents, where white could hardly be read.

### Fixed

- A double-click on a recent project no longer closes the question about unsaved changes again.

### What to know before you start

- There is one scheme of your own. If you change another preset, or load a file, it takes its place. Save it to a file to
  keep it.
- **Older versions cannot read the settings if the scheme is High Contrast or Custom.** They would start with the default
  settings. This only matters if you go back to one of them.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.6.1 (2027-01-01)

ASIO drivers are used for both directions, and run at the sample rate that you choose. There is an installer for
Windows, but no package for macOS yet.

### New

- **The sample rate of an ASIO driver can be chosen**, in the settings of the audio device. The list has what the
  driver supports. It changes for input and output at the same time, and playback goes on. If the driver does not
  accept a rate, the old one stays, with the reason. RustyStudio remembers the rate for the next start.
- The buffer size also says how long it is, for example "256 frames (5.8 ms)".

### Changed

- **With ASIO, the audio input comes from the same driver as the output.** There is no input device to choose any
  more, and no message about different sample rates. Which devices the driver listens to is set in its own
  control panel, as with ASIO4ALL. Monitoring is faster, because there is no buffer in reserve.
- If a project has clips, ASIO drivers are opened at their sample rate.
- The settings only show the name of the ASIO driver, without "First ASIO driver" in front of it.

### What to know before you start

- With ASIO, input and output always share one sample rate and one buffer size.
- All input channels of an ASIO driver are mixed into one. If ASIO4ALL uses several microphones, you hear all of them.
- While RustyStudio plays through ASIO, the input of the driver is always open. Nothing is heard or recorded until a
  track is armed for it.
- With WASAPI, everything is as before.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.6.0 (2027-01-01)

TrackRust is now called RustyStudio. It works as before, but starts afresh: it does not take over anything from
TrackRust. There is an installer for Windows, but no package for macOS yet.

### Changed

- **New name.** The program, its windows, the Start menu and the installer are called RustyStudio. The TrackRust Synth
  is the RustyStudio Synth.
- **Project files end with `.rustudio`.** Projects of TrackRust (`.trackrust`) are not supported.
- **New folder for settings**, autosaved copies, recordings and the list of plugins: `%APPDATA%\RustyStudio`. Settings
  of TrackRust are not taken over, and plugins are looked for once more.
- The program is installed to `C:\Program Files\RustyStudio`.

### What to know before you start

- **Install this version by hand.** TrackRust 0.5.0 finds no installer for it, because that has a new name. From this
  version on, updates from within the program work again.
- **The installer removes TrackRust**, but none of your files. Projects and recordings stay where they are, and so does
  the old folder `%APPDATA%\TrackRust`. Have a look before you delete it: it has the recordings of projects that were
  never saved.
- To finish a song in TrackRust, do that before you install RustyStudio.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.5.0 (2026-12-31)

TrackRust finds its own updates, and installs them if you want it to. There is an installer for Windows, but no
package for macOS yet.

### New

- **Updates.** When TrackRust starts, it asks GitHub whether there is a newer version, at most once a day. If
  there is one, you can install it, skip this version, or be reminded later. TrackRust downloads the
  installer, compares its checksum with that of the release, and asks once more. Windows then asks for the
  permission of an administrator. TrackRust closes, and the new version starts by itself.
- **Check for updates whenever you want**, with **Check for Updates…** in the Help menu, or with **Check now** in
  **Settings**, **General**. The check when TrackRust starts can be turned off there.
- If the project has unsaved changes, TrackRust offers to save them before it closes for an update.

### What to know before you start

- **Version 0.4.0 and older do not look for updates.** Install this one by hand, as before.
- The question about an update never interrupts a recording, and waits until the project is open. The music goes
  on behind it.
- To look for updates, TrackRust connects to GitHub. It sends its version and nothing about you or your
  projects. As with every connection, GitHub sees your IP address.
- If you do not give Windows the permission, nothing changes and TrackRust stays open.
- Updates always go to the usual folder, `C:\Program Files\TrackRust`, also if you chose another one before.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.4.0 (2026-12-31)

Several effects on a track, a timeline that is easier to get around in, and fewer clicks to record. There is
an installer for Windows, but no package for macOS yet.

### New

- **Several effects on a track or bus**, up to 8. The sound goes through them from the top to the bottom. A
  double click in the browser adds one after the others, and so does the **+** next to the instrument. A right
  click on an effect bypasses, moves or unloads it. Each has its own window, parameters and automation.
- **Move the view with the middle mouse button.** Drag anywhere over the clips or the ruler, in time and
  through the tracks. It never selects or changes anything.
- **Height of tracks.** Drag the lower edge of a track, from 30 to 300 points. Clips, waveforms, automation
  and controls follow at once. A double click brings the usual height back. Heights are saved with the
  project.
- **List of open plugins.** A bar above the transport shows every plugin whose own window is open. A click on
  an entry brings the window to the front, and its X closes it. The plugin stays loaded. While its
  window is open, an effect in the timeline and in the mixer has an X that does the same.

### Changed

- **Loading an effect does not replace the one that is there.** Unload that with a right click, if you do not
  want both.
- **The mouse wheel scrolls in time if all tracks are in view.** Otherwise, it goes through the tracks as
  before, now over the ruler as well. Shift and Ctrl with the wheel still scroll in time and zoom.
- **One button to play and to pause**, instead of two, like the space key. The playhead stays where it is.
- **Stop is a button of its own**, with a square, next to the one for recording. It goes back to the start, or
  to the beginning of the loop if that is on. Before, it always went to the very beginning.
- **A track that is armed for audio can be heard**, through its plugin, gain, pan and sends. There is no
  loudspeaker to click any more. Disarming the track or choosing another input ends it. Use headphones, or
  there will be feedback.
- **The windows of several plugins stay visible.** They no longer disappear behind TrackRust when you click
  there to open the next one.
- **Editor** in the panel with the plugins brings a window that is open to the front, instead of closing it.
  The cross there, which has always unloaded the plugin, is a button that says so.
- **R and the input of a track are below its name**, no longer at the right end.
- **New tracks listen to audio.** With its first instrument, a track listens to MIDI, also if its input was
  audio before, and to audio again when the instrument is removed.
- The record button says in one sentence how to arm a track if none is armed.
- Tracks of older projects that have no input get audio, or MIDI if they have an instrument.

### What to know before you start

- **TrackRust 0.3.0 and older cannot open projects that were saved with 0.4.0.** They say that a newer version
  is needed. Projects of older versions open as before, and each plugin becomes the first effect of its track
  or bus.
- An effect that is bypassed keeps running, so it needs as much of the processor as before.
- Opening a project never turns monitoring on by itself. If a track was armed for audio without it, disarm
  and arm the track to hear the input.
- To record without hearing the input, mute the track. It is recorded all the same.
- "Arm or disarm all inputs" (Alt+R) arms all tracks with audio as well, and all of them play the input then.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.3.0 (2026-12-31)

New sounds for your notes: a sampler, and instruments from other makers. There is an installer for Windows,
but no package for macOS yet.

### New

- **Sampler.** It plays a WAV file at the pitch of the notes, with up to 16 at once. Its window has the file,
  the gain, the root note and the release. Files with any sample rate are in tune.
- **Instrument plugins** in the CLAP and VST3 formats. They play the notes of clips exactly to the sample, and
  those of a keyboard. Their own windows, presets and parameters work as with effects, and all of it is saved
  with the project.
- **Choice of the instrument**: the field with the ♪ lists the TrackRust Synth, the Sampler and all
  instrument plugins.
- **The browser has a group for instruments** above the effects. A double click loads one on the selected
  track.
- **Automation** of all parameters of the Sampler and of instrument plugins.
- More folders to look for VST3 plugins, with the environment variable `VST3_PATH`.

### Changed

- TrackRust scans the plugins once more at the first start, to tell instruments from effects.
- Plugins that are only instruments are not skipped any more.
- The parameters of plugins that cannot save their state are found by their IDs, also if another version of
  the plugin has them in another order.
- The hint about the latency compensation in the settings says when the automatic one is not enough.

### What to know before you start

- Instruments only get notes with their velocity: no pitch bend, no sustain pedal and no other controllers.
  Notes from a keyboard begin with the next block of audio.
- The parameters of plugins follow automation once per block of audio.
- There are no plugins with several outputs. Those that cannot be used are listed in **Settings**,
  **Plugins**, with the reason.
- The Sampler has a single sample for all notes, and no loop.
- Choosing an instrument, and loading a sample, cannot be undone.
- A plugin that crashes takes TrackRust down with it.
- TrackRust 0.2.0 and older cannot open projects with a Sampler or an instrument plugin.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.2.0 (2026-12-30)

TrackRust listens: microphones and instruments can be heard through tracks and recorded. There is an
installer for Windows, but no package for macOS yet.

### New

- **Choice of an audio input**, in the settings and in the window at the top right, with a meter. It is off
  until you choose one, and TrackRust remembers it.
- **Input of each track**, next to the button R: none, audio or MIDI. R arms the track for that.
- **Monitoring.** The loudspeaker of a track that is armed for audio lets you hear the input through it,
  with its plugin, gain, pan and sends. Use headphones, or there will be feedback. A small meter shows the
  level of the input on every track that is armed for audio.
- **Recording audio.** The record button records the input to a WAV file, which becomes a clip on every track
  that is armed for audio. The file goes to the folder `Recordings` next to the project, or to a folder of
  TrackRust if the project has never been saved.
- **Audio and MIDI at the same time**, in one go. If one of them is not possible, the other one is recorded,
  and a message says what is missing.
- **Latency compensation.** Recordings are moved to where they were meant to be. TrackRust estimates by how
  much, and you can enter a value that you have measured.
- A recording is **one step to undo**, however many clips it has made, and is saved with the project like any
  other clip.
- The time of the recording is shown next to the buttons at the bottom, and the tracks that are recorded are
  red.

### Changed

- Armed tracks only get MIDI if that is their input. It becomes so by itself when a track gets an
  instrument, and for all tracks of older projects that were armed or have one.
- A track that is disarmed only lets go of the keys that are down. The notes of its clips go on.
- The record button says what is missing for audio as well.
- No copy is saved in the background while recording. That happens right afterwards.
- The loudspeaker of a track is dimmed while the track is silent, but is a button now.

### What to know before you record

- **The automatic latency compensation only estimates the buffers**, about 20 ms on our computer. USB headsets
  and the shared mode of WASAPI can add about 70 to 80 ms more. Use *Manual* when recordings land late: on our
  computer, the right value is about 98 ms.
- One buffer of the input, about 10 ms, is kept in reserve to avoid gaps. It adds about 10 ms to the latency of
  monitoring.
- The input always uses WASAPI, also with an ASIO driver as the output, and needs the sample rate of the output.
  There is no resampling.
- Different devices for input and output drift apart, because nothing makes up for their different clocks.
- There is no punch-in, no overdubbing, no loop recording, and there are no takes.
- Recordings have the sample rate at which TrackRust runs. Undo leaves their files on the disk, and they are
  not copied when the project is saved somewhere else.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).

## 0.1.1 (2026-12-30)

Less clicking for plugins, a choice between audio outputs, and clearer controls. The installer for Windows
is available now, and the package for macOS follows later.

### New

- **Plugins are remembered.** TrackRust scans for them by itself when it starts for the first time. From
  then on, the browser shows them at once. **Rescan** in the browser, or **Rescan plugins** in the settings,
  finds new ones.
- **Choice of the audio output**, in the settings and in the window at the top right. Playback goes on at
  the same place, and TrackRust remembers the output.
- **The panel Plugins** (V, or the View menu) has all plugins in use, with their parameters and a button to
  automate each of them.
- **The delay of plugins is shown** in that panel, in samples and together with that of the audio device.
  It is not compensated.

### Changed

- A click on the name of a plugin, in the timeline or in the mixer, opens the window of the plugin itself.
  A right click offers its parameters and unloads it. The window "Plugin on Track" is gone.
- Without a plugin, the same click offers all plugins to choose from.
- Buses can be selected in the mixer, and then get the plugins from the browser.
- The gain of tracks and of the master in the timeline is an arrow from left to right, with the levels of
  both sides below it.
- The record button says what is missing: a MIDI input, or an armed track. Without an input, it does not
  start any more.
- The plugins that cannot be used, and the reasons, are now in **Settings**, **Plugins**.

## 0.1.0 (2026-12-29)

The first release. The installer for Windows is available now, and the package for macOS follows later.
This version covers the milestones M0 to M8 of the roadmap.

### What it can do

- **Audio output** through ASIO or WASAPI, with a choice of buffer sizes.
- **Timeline** with audio and MIDI clips on up to 64 tracks: move, trim, split, copy and duplicate
  clips, on a grid if you like. Tempo, loop range, and undo for everything in the timeline.
- **Mixer** with gain, pan, mute and solo, up to 16 buses, sends after the fader, level meters, and a
  limiter on the master.
- **Automation** of gain, pan and sends, and of the parameters of instruments and plugins.
- **MIDI**: a piano roll, and recording from a keyboard.
- **TrackRust Synth**, a subtractive synthesizer with four waveforms, an envelope and a low-pass
  filter.
- **Effect plugins** in the CLAP and VST3 formats, one for each track and bus. Plugins are scanned in
  processes of their own, so a broken one cannot crash TrackRust during the scan.
- **Projects** in readable text files, with the settings of all plugins. A copy is saved in the
  background, and offered after a crash.
- **Settings** with three colour schemes.

### What to know before you start

- There is no package for macOS yet.
- There is no recording of audio, no hosting of instrument plugins, and no resampling: files need the
  sample rate of your audio device.
- A plugin that crashes takes TrackRust down with it.
- The installer is not signed, so Windows warns about it. The
  [README](https://github.com/grogas7/RustyStudio#install) tells how to go on.

The full list is in
[Known issues](https://github.com/grogas7/RustyStudio/blob/main/docs/KNOWN_ISSUES.md).
