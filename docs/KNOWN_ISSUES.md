# Known issues and limitations of 0.9.0

What does not work, or not in the way you may expect. The [roadmap](ROADMAP.md) has what is planned for
later. Please report anything else as an
[issue](https://github.com/grogas7/RustyStudio/issues).

## Installation

- **The installer is not signed.** Windows SmartScreen warns about it. The
  [README](../README.md#install) tells how to go on.
- **There is no package for macOS yet:** macOS packaging still pending runner availability. GitHub had no
  machines with macOS for it. The program compiles there and its automatic tests have passed, but nobody
  has used it on a real Mac.
- There are no packages for Linux.
- **Nothing is taken over from TrackRust**, as the program was called until 0.5.0: no settings, no projects
  (`.trackrust`) and no autosaved copies. Its folder `%APPDATA%\TrackRust` stays on the disk, and the installer only
  removes the old program.

## Updates

- **TrackRust 0.5.0 cannot update itself to RustyStudio.** It looks for an installer with the old name, and says that
  there is none for this system. Install RustyStudio by hand, which removes TrackRust.
- **Updates can only be installed on Windows.** Elsewhere, RustyStudio says that there is a newer version, but has
  no installer for it: macOS packaging still pending.
- **Installing needs the rights of an administrator**, because RustyStudio is installed for all users. Windows names
  an unknown publisher, because RustyStudio is not signed.
- **An update needs a restart of RustyStudio**, because Windows cannot replace a program that is running. RustyStudio
  closes, and starts again after the installation.
- **There is no way back to the old version from within RustyStudio.** Remove the new one in the settings of Windows and
  install the old one by hand. Projects that were saved with the new version may not open in the old one.
- **The checksum can only be verified if the release has `SHA256SUMS.txt`.** Without it, RustyStudio says so and lets
  you decide. The checksum comes from the same place as the installer, so it finds damaged downloads, but would
  not help if somebody took over the releases themselves.
- **RustyStudio 0.8.0 and older versions look for a new version only once in 24 hours**, no matter how often they are
  started. So a new version, or a reminder, can take a day to appear. "Check now" always asks, and the 24 hours begin
  again with it. Since 0.8.1, RustyStudio looks for one with every start.
- **RustyStudio only looks for a new version by itself when it starts**, not while it runs.
- **The API of GitHub answers 60 requests per hour for each network.** RustyStudio needs it only if the page of the latest
  release does not help, or to show what is new in a version that it offers. If the limit is reached then, the update is
  offered without these notes. Only if neither of the two answers, the check fails and says why.
- **Pre-releases are ignored**, such as 1.0.0-beta.1.
- **Updates go to the usual folder** (`C:\Program Files\RustyStudio`), even if RustyStudio was installed in another one.
  That one is removed then. Shortcuts that you have made yourself may not work any more.
- If a plugin keeps RustyStudio from closing for more than two minutes, the update is not installed.
- After a click on Cancel, a download that has stalled can take up to 30 seconds until its file is deleted.
- Close other copies of RustyStudio before you install an update. Otherwise, Windows may ask to close them, or to
  restart the computer.

## Welcome page and colours

- **A colour scheme changes the whole window.** All of its colours follow from the scheme. These do not, because they are
  not painted by RustyStudio, or have to stay as they are:
  - the windows of plugins, and the frames around them
  - the title bar of the window, which Windows paints. It is only dark or light, like the scheme
  - the dialogs to open and save files
  - the icon of the program
  - the shadows of windows and menus, which are always black, and the rainbow in the picker for colours
  - the hue of green and red. They have a meaning, so they only become brighter, darker or weaker
- **The colours for tracks belong to the scheme**, not to the project. With another scheme, the same tracks look
  different. A track cannot be given a colour of its own: it gets the next one of the 16.
- **There is one scheme of your own.** Changing another preset or loading a file replaces it without asking. Save it
  to a file first if you want to keep it.
- **Scheme files are only on your computer.** RustyStudio does not copy them anywhere or keep a list of them, and the
  program cannot be started by opening one. Load them in the editor.
- Changes to the scheme cannot be undone. Choose the preset again to begin anew.
- An accent can be chosen that can hardly be seen on the background, such as black on black. Everything else can
  always be read.
- Versions up to 0.6.1 cannot read the settings if the scheme is High Contrast or Custom, and start with the default
  settings.
- RustyStudio looks for the files of recent projects every few seconds while the list is visible. On a drive in the
  network that is turned off, it can take half a minute until they are marked as missing. The rest goes on meanwhile.
- The list has no dates, only how long ago a file was changed.

## Audio devices

- Another output can only be chosen if it has the sample rate of the clips.
- If the output is unplugged while playing, choose another one, or the same one again when it is back
  (only tested with a simulated device).
- ASIO drivers can be changed while RustyStudio runs, but this was only tested with one driver, because there
  was no second one. If a driver refuses, RustyStudio keeps the old one and says so. Which device a general
  driver such as ASIO4ALL uses is set in its own control panel.
- **ASIO** needs the driver of your audio interface, or a general one such as ASIO4ALL. Without one,
  RustyStudio uses WASAPI, where Windows fixes the buffer at about 10 ms.
- Changes in the control panel of an ASIO driver may need a restart of RustyStudio. Requests of the
  driver to be reset are ignored.
- **There is no resampling.** Files must have the sample rate of the device to be imported. The rate
  cannot be changed while there are clips, and a project does not change it either. If a project is
  opened with a device that does not fit, its clips are silent, with a warning. With ASIO, choose the right sample
  rate in the settings then, and open the project again.
- **The sample rate can only be chosen with ASIO**, and is the same for input and output, like the buffer size. Some
  drivers only say that they do not support a rate when it is tried. Then the old one stays. This was only tested
  with ASIO4ALL.
- The sample rate that you have chosen for ASIO is remembered for the next start. If there are clips, theirs is used
  instead.
- The latency at the top right is that of the device and of the plugins together. What the device and its driver add
  without saying so is not in it.
- The libraries for ASIO and for audio devices take two brief locks of their own around every audio
  callback, and a third one for the input of an ASIO driver. RustyStudio itself takes none.

## Audio input

- **The input must have the sample rate of the output.** On Windows, both are set in the settings for sound.
  There is no resampling, so RustyStudio refuses other inputs and says why.
- **Use the same device for input and output if you can.** Different devices have different clocks. As
  nothing makes up for that, there may be a click every now and then, also in recordings. The meter in the
  settings tells how many samples were missing or dropped.
- **With ASIO, the input is always that of the driver.** Other devices cannot be used at the same time. If the input
  stays silent, look into the control panel of the driver: ASIO4ALL may listen to another microphone, or to none. A
  driver whose input cannot be opened still plays, and the settings say why.
- While RustyStudio plays through ASIO, the input of the driver is always open, so Windows shows that the microphone
  is in use. Nothing is heard or recorded until a track is armed for it.
- There is one input for all tracks. All of its channels are mixed to one, so a microphone on one of two
  channels is half as loud. An audio interface with many inputs makes it even quieter, because ASIO uses all of them.
  The same goes for ASIO4ALL: every input that is turned on in its control panel is part of the mix, so turn off
  those that you do not need.
- What you hear is late by at least two buffers of the input and one of the output, which is about 30 ms with
  WASAPI. One of these buffers, about 10 ms, is a reserve: without it, there would be gaps in the sound. ASIO
  does without the reserve, and its buffers can be much shorter. Some
  microphones and audio interfaces can play their input directly, without any of that.
- **A track that is armed for audio always plays the input.** There is no button to turn only that off. Mute
  the track to record without hearing it. With loudspeakers there is feedback, so use headphones.
- **Several armed tracks all play the input**, so it gets louder with each of them. Tracks listen to audio
  unless they have an instrument, so "Arm or disarm all inputs" (Alt+R) arms those as well.
- Projects from version 0.3.0 and older can have tracks that are armed for audio, but were not monitored.
  They stay silent until they are disarmed and armed again. The same goes for an armed track whose
  instrument is removed.
- If the input is unplugged, it is turned off, and has to be chosen again when it is back.

- **Monitoring waits for plugins like everything else.** If a plugin anywhere in the project has a delay, you hear
  yourself later by the whole compensation, even on a track without any plugin. Unload such plugins while you record,
  or listen to yourself through the audio interface.

## Recording audio

- **If you play along to a mix that waits for plugins, your recording is late by that much.** The compensation of the
  input latency is only about the audio device. It is the same for notes from a MIDI keyboard, and for automation that
  is recorded. For audio, add the latency of the plugins with *Manual*.
- **The automatic compensation of the latency is too small.** *Auto* only estimates the latency of the buffers,
  one of the input and one of the output, which is about 20 ms on our computer. USB headsets and the shared mode
  of WASAPI can add about 70 to 80 ms more, which they do not report. Use *Manual* when recordings land late: on
  our computer, with USB headphones and a wireless microphone, the right value is about 98 ms. Measure yours once
  and enter it, see the [README](../README.md#recording-audio).
- The compensation leaves out the beginning of the recording. If that is all there is, there is no clip.
- A recording begins with an audio buffer, not exactly where the button was pressed.
- **There is no punch-in, no overdubbing, no loop recording and there are no takes.** The loop is ignored while
  recording. Clips that overlap are all heard.
- The tracks that get the audio are those that are armed when the recording begins. For MIDI, tracks can be
  armed and disarmed at any time.
- **Undo leaves the WAV file on the disk**, and so does deleting the clip. Nothing ever cleans up the folders
  with recordings.
- **Recordings of a project that was never saved stay in a folder of RustyStudio**
  (`%APPDATA%\RustyStudio\recordings`), also when the project is saved later. They are not copied, and neither are
  others when a project is saved somewhere else.
- Files have the sample rate at which RustyStudio runs, which is that of the output. With an output that has
  another one, their clips are silent, like all others.
- A recording is kept in memory as well, which takes about 11 MB per minute at 48 kHz. A single file can be up to
  4 GB, which is six hours.
- If RustyStudio crashes while recording, the file is there up to the last second or so, but no clip refers to it.
- Choosing another output ends the recording.
- Recording audio and MIDI at the same time, and unplugging a microphone while recording, were only tested
  with simulated devices.

## Plugins

- **A plugin that crashes takes RustyStudio down with it.** Only the scan runs in processes of its own.
- **VST3 plugins and the windows of plugins need Windows.** Elsewhere there are CLAP plugins, with
  sliders for their parameters.
- Only effects with one mono or stereo input and output, and instruments with one such output. All others
  are in the list of skipped plugins, in **Settings**, **Plugins**.
- At most 8 effects on each track and bus, and all of them one after the other: there are no parallel chains.
- **A bypassed effect keeps running.** It needs as much of the processor as before, and it keeps its delay.
- Moving an effect while playing can be heard as a small click. Unloading one, or bringing it back, can as well. If an
  effect has a delay, its track or bus fades out and in again instead.
- An effect cannot be moved to another track or bus.
- **At most 250 ms of delay are made up for**, at any sample rate. What takes longer is heard too late, with a warning.
  All other tracks and buses still fit together.
- **The compensation relies on what plugins say.** If one says nothing, or something wrong, its track is late or early.
  Nobody checks it.
- When a plugin is loaded or unloaded, or changes its delay, the track or bus that it is on is silent until everything
  has adjusted, which takes as long as the total delay of all plugins. After that, a bus may be out of step with its
  tracks for the same time.
- CLAP plugins are restarted when they want another delay, once per second at most. They are silent for a moment, and
  lose what was still ringing. VST3 plugins are just asked again. If a plugin does not report a change, use the button
  **Refresh latency** on its card.
- **Every project with a plugin that has a delay is heard later as a whole.** Faders, mute and the start of playback
  take effect that much later, and the playhead is ahead of what you hear.
- Waiting takes memory: up to 128 KB for each track, bus and effect with a delay at 48 kHz, and up to 512 KB at 192 kHz.
- Loading some plugins blocks the window for a few seconds, such as AmpliTube 5. The first block of
  audio of AmpliTube 5 takes about 3 ms, so loading it during playback can be heard as a click with
  small buffers.
- AmpliTube 5 needs several hundred MB for each track, and gives them back late. See
  [PERFORMANCE.md](PERFORMANCE.md).
- Dragging the window of a plugin may block RustyStudio until it is let go (not tested).
- The windows of plugins stay in front of RustyStudio, so they can cover parts of it. Move, minimize or close
  them. They only make way for a question, such as whether to save.
- New plugins only appear after **Rescan**. So do plugins that were updated, if they contain others now.
- Whether a VST3 plugin has a window of its own only turns out when it is to be opened. Without one, its
  parameters are shown instead.
- Only the values of the selected effect follow automation in the panel. Its card is the only one that is
  open.
- Plugins are found by their full path. If one is missing, the project opens without it and says so.
  Saving it like that loses the settings of the plugin and the automation of its parameters.
- Plugins are silent for a moment, with a short fade, while their settings are saved. That includes
  the copy in the background, and can be heard during playback.
- Changes that a plugin makes by itself, not through its parameters or its window, do not count as
  unsaved.

## Instrument plugins

- **They only get notes with their velocity.** Pitch bend, the sustain pedal, the modulation wheel and all
  other controllers are ignored.
- Notes in clips are exact to the sample. Those from a keyboard begin with the next block of audio.
- **No plugins with several outputs**, and none that play different sounds on different channels: all notes
  are on the first one. If a VST3 plugin has more outputs in addition to its main one, only that is heard,
  and a CLAP plugin with several is skipped. An audio input, such as for a vocoder, is silent.
- Plugins do not get to know the tempo or the position. An arpeggiator, or anything else that follows the
  tempo, uses its own.
- Automation changes the parameters once per block of audio, like those of effects.
- **A plugin that crashes takes RustyStudio down with it**, like effects.
- If a plugin is missing when a project is opened, its track is silent and has no instrument any more.
  Saving the project like that loses the settings and the automation of the instrument.
- If another version of a plugin has other parameters, RustyStudio finds them by their IDs. If an ID is gone,
  the parameter in the same place takes over the automation, with a warning.
- Only tested with Dexed 1.1.1, as CLAP and VST3, and not with a real keyboard.

## Editing and undo

- **These cannot be undone:**
  - arming a track, and hearing its input. Undoing something else must not change what gets recorded, or turn on a
    microphone. The source of the input can be undone, but then you have to arm the track again to hear it
  - **what you change in the own window of a plugin**, for example another preset. The plugin does not tell what has
    changed, or how it was before. The sliders of RustyStudio can be undone
  - the height of tracks, which has nothing to do with the sound
  - what is not a part of the project: devices, settings, colours, the mode next to **Automation**, and which panels are
    open
- **Dragging a fader, a slider or a number is one step**, from pressing the button to letting go. What is typed, clicked
  or chosen in a menu is a step of its own. Changes of the tempo in a row are a single step.
- **The last 200 steps can be undone.** Opening a project or a new one forgets them, and they are not saved.
- **A plugin that was unloaded stays in memory as long as it can come back**, in the last 200 steps or until another change
  follows after undoing. There are at most 16 of these. RustyStudio saves the settings of the oldest ones and loads them
  again when they are needed, which can take a few seconds. If that fails, a message says so, and the effect is missing.
- The own window of a plugin is closed when it is unloaded, and stays closed when it comes back.
- Samples and audio files that only undo can bring back stay in memory as well.
- **Undo does not remove the star for unsaved changes**, not even back to the state that was saved.
- While playing with **Follow** on, the timeline returns to the playhead when the middle mouse button is
  released. Turn Follow off to look somewhere else.
- Where clips overlap, all of them are heard, but only the newest one is seen.
- Copying clips also writes their names to the clipboard of the system.
- The time signature is always 4/4.
- Step clips, folder tracks, markers, macros, and the panel for inputs are greyed out. They do not exist
  yet.

## Mixer

- At most 64 tracks, 16 buses, 4 sends per track and 64 sends in total.
- All tracks and buses go to the master. Sends are always taken after the fader, and buses cannot
  send to other buses.
- The limiter keeps the output from clipping. It has no lookahead, and is not a tool for mastering.

## Automation

- **Parameters of plugins change every 32 samples at most**, which is 0.7 ms at 48 kHz. A plugin gets up to 128 such
  values per block of audio, for all of its parameters together. If more than about eight of them are automated at the
  same time, the steps get longer, but none is left out.
- **Whether a plugin makes use of it is up to the plugin.** Many VST3 plugins, such as those made with JUCE, only look at
  the last value of each block. Fast curves are heard as steps there as before. Smaller buffers help.
- Gain, pan, sends and the master go on a straight line from the beginning of a block to its end. So a point in the
  middle of a block is not exact.
- If you drag a slider, the plugin gets there within a block. A value that you type applies with the next block.
- **The own windows of plugins are not recorded.** Only the controls of RustyStudio are: faders, pans, sends, and the
  sliders in the panel **Plugins** and in the windows of instruments. Mute, solo and bypass cannot be automated.
- **Write mode replaces the curve as soon as playback starts**, with the value that is set, even if you do not move
  anything. The mode is saved with the project. Choose Read when you are done. Ctrl+Z brings the old curve back.
- **A value is recorded every 20 ms, or with each block of audio if that takes longer.** It only becomes a point where a
  straight line would be off by more than 0.2% of the whole range, which is about 0.13 dB for a fader. A sudden
  change becomes a slope of 20 ms, except for switches and choices, which jump. If a lane gets longer than 1024
  points, its latest recording becomes less exact until it fits.
- What you do is recorded at the place of the playhead. You hear that a bit later, by the latency of the output.
- **With the loop on, each round replaces what the last one has recorded.** All rounds together are one step to undo.
  Moving the playhead leaves out what is in between.
- A click on a fader is no drag. With Touch, it only changes the value that returns later. Latch and Write record it.
- Changing the tempo, editing a lane, or removing what is being recorded divides the recording into two steps. So does
  saving.
- Undoing something while playing ends all recordings. With Write, they begin again with the next start of playback, or
  when you move the control.
- No copies are saved in the background while automation is being recorded.
- After a recording with Touch, the fader goes back to the curve. Your last value returns when playback stops, as ever.
- **The parameters of plugins change once per block of audio.** Fast curves are heard as small steps
  with plugins that do not smooth their parameters, such as Airwindows. Gain, pan, sends and the
  master are smooth.
- At most 128 parameters, with 1024 points each, connected by straight lines.
- Automation stays where it is when clips are moved, copied or deleted.

## MIDI, the synthesizer and the Sampler

- **MIDI input and recording are as exact as a block of audio is long.** Notes in clips are played
  exactly to the sample.
- Recording was only tested with simulated input, not with a real keyboard.
- Only notes and their velocity count. Controllers, pitch bend and the sustain pedal are ignored.
- There is no quantization, and no recording in a loop. Moving the playhead or changing the tempo ends
  a recording.
- Editing the clips of a track while playing ends the notes that sound on it. Changing the tempo does
  so on all tracks.
- A note that begins before the playhead is not heard when playback starts in the middle of it.
- Only one of the MIDI editor and the mixer is visible at a time.
- The RustyStudio Synth has 16 voices with one oscillator each, a filter without an envelope of its own, and
  no presets.
- **The Sampler has one sample for all notes, and no loop.** A note that is longer than the sample is silent
  in the end. It has 16 voices as well.
- The Sampler changes the pitch by playing faster or slower. Far above the root note, the sound gets
  wrong frequencies.
- Files with more than two channels are played in mono. The whole file is kept in memory, which takes about
  23 MB per minute.
- A missing sample is only looked for again when the project is opened, or with "Load sample…".

## Projects

- **Projects of TrackRust (`.trackrust`) are not supported**, and the dialogs do not show them.
- Audio files are not copied into the project, which only refers to them. A missing file cannot be
  replaced: its clips stay, silent and with a red outline, until the file is back and the project is
  opened again.
- All projects that were never saved share a single copy for the case of a crash.
- There are no templates. Settings are for the whole program, not for each project.
