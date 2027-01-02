# RustyStudio

[![License: GPL v3 or later](https://img.shields.io/badge/License-GPLv3%2B-blue.svg)](LICENSE)

RustyStudio is a free digital audio workstation (DAW) for Windows, written from scratch in Rust. There
is no package for macOS yet. It arranges audio and MIDI clips on a timeline, mixes them with
effect plugins, buses and automation, records microphones and keyboards, and plays notes with a
synthesizer and a sampler of its own, or with instrument plugins.

![The edit with audio and MIDI clips, automation, the mixer and the plugins panel](docs/images/edit.png)

- **Timeline**: move, trim, split, copy and duplicate clips on a grid
- **Audio and MIDI clips**: WAV files, and notes that are drawn in a piano roll or recorded from a
  keyboard
- **Recording** of audio and MIDI at the same time, with monitoring through the plugins of a track, and
  compensation of the latency
- **Mixer**: gain, pan, mute and solo for every track, buses, sends, meters, and a limiter on the
  master
- **Automation** of gain, pan and sends, and of the parameters of plugins and instruments, drawn by hand or
  recorded by moving faders
- **Undo** for clips and notes, the mixer, plugins and instruments
- **Effect and instrument plugins** in the CLAP and VST3 formats, with their own windows, compensation of their
  delay, and automation that is exact to a few samples
- **RustyStudio Synth**: four waveforms, an envelope, and a low-pass filter
- **Sampler**: plays a WAV file at the pitch of the notes
- **Low latency**: ASIO and WASAPI, with a choice of outputs
- **Projects** with all settings, a copy that is saved in the background, and recovery after a crash
- **Colour schemes**: four to choose from, and an editor for your own
- **Updates** from within the program

This is version 0.9.0, an early one. Until version 0.5.0 it was called TrackRust, see
[Coming from TrackRust](#coming-from-trackrust). Please read [what it cannot do yet](#known-limitations).

## Install

The installer for Windows is available now, from the
[releases](https://github.com/grogas7/RustyStudio/releases). It is not signed with a certificate, because
those cost money every year, so Windows warns you about it once. `SHA256SUMS.txt` has its checksum.

### Windows

Windows 10 or 11, 64 bit.

1. Open `RustyStudio-0.9.0-windows-x64.msi`. If "Windows protected your PC" appears, click **More info**
   and then **Run anyway**.
2. Follow the installer. It asks for the permission of an administrator, because RustyStudio is
   installed for all users.
3. Start **RustyStudio** from the Start menu.

RustyStudio plays through ASIO if your computer has an ASIO driver, and through WASAPI otherwise. For
low latency, install the driver of your audio interface, or a general one such as ASIO4ALL. The button
at the top right of the window switches between them, chooses the output, and changes the size of the
buffer.

Later versions can be installed [from within RustyStudio](#updates).

To remove RustyStudio, use **Settings**, **Apps** in Windows. Your settings stay in
`%APPDATA%\RustyStudio`.

### Coming from TrackRust

RustyStudio is the new name of TrackRust. It starts afresh, and takes nothing over:

- **Install it by hand.** TrackRust 0.5.0 cannot update itself to RustyStudio, because it looks for an installer with
  the old name. The installer of RustyStudio removes TrackRust.
- **Projects of TrackRust are not supported.** They end in `.trackrust`, and RustyStudio only opens `.rustudio`.
- **Settings are not taken over.** Choose your audio device and the rest again. RustyStudio also looks for your plugins
  once more.
- **Nothing of yours is deleted.** The old folder `%APPDATA%\TrackRust` stays. It also has the recordings of projects
  that were never saved, so have a look before you delete it.

### macOS

There is no package for macOS yet. It has to wait until GitHub has machines with macOS to build it. Until
then, see [Build from source](#macos-future-and-untested).

## Quick start

1. **Import a WAV file.** Click the name of a track to select it, then **Import WAV** above the
   timeline. The file appears at the playhead. It needs the sample rate of your audio device, which is
   shown in the settings of the device, at the top right.
2. **Play.** Press Space, or the button with the triangle at the bottom. Drag clips to move them, and their edges to trim them. S splits the clip
   under the pointer, and Ctrl+Z takes everything back.
3. **Add some notes.** Select another track and press G. This adds a MIDI clip with the RustyStudio
   Synth, and opens the piano roll. Double-click in the grid to add notes. The field with the ♪ in
   the row of the track opens the synthesizer. There you can also choose the **Sampler** and load a
   WAV file, such as a drum or a voice, or one of your instrument plugins.
4. **Load a plugin.** Select a track and double-click a plugin in the browser on the right. Effects and
   instruments go to their own places on the track. At the first start, RustyStudio looks for your plugins,
   which can take a minute. Click the name of the effect in the row of the track to open its window, and
   press V for its parameters.
5. **Mix.** Press M for the mixer. **+ Bus** adds a bus, for example for a reverb, and **+ Send** in
   the strip of a track sends its sound there.
6. **Save the project** with Ctrl+S, as a `.rustudio` file. Keep the WAV files in the same folder, and
   you can move all of it together.

## Guide

### Window

The tab **Welcome** is the place to begin with:

- **New Project** and **Open Project…** do the same as in the File menu, and **Open Edit** goes to the timeline of the
  project that is open now.
- **Recent Projects** has the last 10 projects that were opened or saved, and when their files were last changed. Click
  one to open it. If there are unsaved changes, RustyStudio asks about them first.
- A project whose file is gone stays on the list, marked as **Missing**, because its drive may only be disconnected. It
  can be opened again as soon as the file is back. The × at the end of a row, or a right-click, removes a project from
  the list, but never its file.
- **Audio Devices** has all settings of the audio device. They are the same as in **Settings**, **Audio Devices**, and as
  in the window behind the button at the top right.
- **Colour Scheme** has a moon for Waveform Dark, a sun for Light, and a palette. The palette goes back to your own scheme,
  if you have made one, and opens the [editor](#colour-schemes), which has more schemes to choose from. The outline shows
  which of the three is in use.

![The Welcome page with recent projects, the settings of the audio device and the colour scheme](docs/images/welcome.png)

The tab **Edit 1** has the timeline in the middle, a panel with common actions on the left, and
the browser on the right. Both can be hidden in the View menu. Everything else is in the menus
and in the other tabs. Entries that are greyed out do not exist yet.

- The browser lists plugins, WAV files and tracks. Instruments have a group of their own above the
  effects. Select a track, then double-click a plugin
  to load it there, or a file to put it at the playhead. In a small window, the panel with the
  plugins takes its place.
- The button at the top right opens the settings of the audio device. The **output device** can be
  changed while playing. It needs the same sample rate as the clips. If it is missing at the next
  start, RustyStudio says so and plays through the default one.
- With **ASIO**, the **sample rate** can be chosen there as well. The list has what the driver supports. Input and
  output always share one sample rate and one buffer size. RustyStudio remembers the rate that you have chosen for
  the next start. Clips only play at their own sample rate, so it cannot be
  changed while there are any with the old one. With WASAPI, the sample rate is set in the settings of Windows.
- **Settings** has the [colour scheme](#colour-schemes), options for clips and tracks, and more. They are saved at
  once, for all projects. Playback goes on while another tab is open.
- The **Master** row above the tracks has the gain, the levels and the limiter of the sum of
  all tracks. The limiter keeps it from clipping, and is on at first. "GR" shows by how many
  decibels it turns the sound down.
- Drag or click the tempo in the **Tempo** row or in the transport bar to change it.

### Colour schemes

**Settings**, **Appearance** has four schemes: Waveform Dark, Midnight Blue, Light and High Contrast. **Show editor…**
next to them, or the palette on the Welcome page, opens an editor like the one in Waveform, with the same controls. It
can stay open while you work, and the whole window follows every change at once.

![The editor for the colour scheme in front of the edit](docs/images/colours.png)

- **Hue**, **Saturation**, **Background**, **Highlights** and **Vividness** are sliders with a number that can be typed
  as well. From a background of 50 on, the scheme is light.
- **Primary Accent** and **Secondary Accent**: drag to change the hue, or click for all colours.
- The **16 colours** at the bottom are for tracks and their clips. They follow the sliders. Click one to choose another
  colour, which then stays as it is. With a right-click, it follows the sliders again.
- As soon as you change anything, the scheme is called **Custom**. RustyStudio remembers it for the next start, also
  while you use another one. There is one of these, so a change to another preset replaces it.
- The disk saves the scheme to a `.rustyscheme` file, and the folder loads one. That way you can keep several schemes, or
  give them to others.

[Colour schemes](docs/COLOUR_SCHEMES.md) explains how all colours follow from these values.

### Timeline

- **Import WAV** adds a file to the selected track, at the playhead.
- Click the ruler to move the playhead. With **Follow** on, the timeline scrolls along with the playhead
  while playing.
- Hold the middle mouse button and drag to move the view, in time and through the tracks. It never
  selects or changes anything.

  | Mouse | Over the clips and the ruler |
  |---|---|
  | Middle button, drag | Move the view in both directions |
  | Wheel | Scroll through the tracks, or in time if all of them are in view |
  | Shift + wheel | Scroll in time |
  | Ctrl + wheel | Zoom around the pointer, like + and - and the buttons |

- Drag the lower edge of a track to change its height, from 30 to 300 points. Clips, waveforms and the
  automation follow. Double-click the edge for the usual height. Heights are saved with the project, but
  are not a step to undo.
- The first button at the bottom plays, and pauses while something plays, like Space. The playhead stays
  where it is. The button with the square stops and goes back to the start, or to the beginning of the loop
  if that is on.
- Click clips to select them, with Ctrl or Shift for several, or drag a rectangle around them
  in an empty lane. Drag them in time and to other tracks, and drag their edges to trim them.
  The files themselves are never changed. Where clips overlap, all of them are heard.
- With **Snap** on, all of this happens on the grid: bars, quarter notes or eighth notes.
- Drag in the ruler to select time. The loop button repeats it, or everything if nothing is
  selected.
- Below the name of each track are **R**, which arms it, and its input: audio, MIDI or none. At the right
  end are its effects and its instrument (♪), pan, gain, levels, mute, solo and automation, and a loudspeaker that
  shows whether it can be heard. The gain is the green arrow: drag it to the
  right for more. The line in it is at 0 dB, and the levels of both sides are below it.
  Double-click pan or gain to reset it. Right-click the name of a track to remove it.

| Key | Action |
|---|---|
| Space | Play or pause |
| S | Split the clip under the pointer, or at the playhead if there is none |
| Delete, Backspace | Delete the selected clips |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, and paste at the playhead on the selected track |
| Ctrl+D | Duplicate the selected clips right after themselves |
| Ctrl+A | Select all clips |
| Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y | Undo, redo |
| Escape | Cancel a drag, or select nothing |
| T | Insert a new track |
| G | Insert a MIDI clip |
| Alt+R | Arm or disarm all tracks |
| W, End | Jump to the start or end of the selected clips, or of everything |
| F5 | Zoom to fit |
| B | Show or hide the browser |
| M | Show or hide the mixer |
| V | Show or hide the plugins |
| Ctrl+N, Ctrl+O | New project, open a project |
| Ctrl+S, Ctrl+Shift+S | Save the project, or save it somewhere else |
| Ctrl+Q | Quit |

The same commands are in the menu of a clip. Right-click an empty lane to paste there.

**Undo** covers clips, notes, tracks, automation, tempo, loop range and snapping, and everything in the mixer: gain,
pan, mute, solo, the input source, buses, sends, the master, effects, instruments and their parameters. A few things
are left out, see [Known limitations](#known-limitations).

- Dragging a fader or a slider is one step, however long it takes. A double-click that resets it is one as well.
- A plugin that was unloaded comes back exactly as it was, with its automation. Its own window is closed then.
- Undoing a setting never interrupts notes that are playing.
- The last 200 steps can be undone, until another project is opened.

### Mixer

Press M to show or hide the mixer. It has a strip for every track, then one for every bus, and
the master at the right end. The strips of tracks and the controls in the timeline are the same
thing in two places.

- **+ Bus** adds a bus, for example for a reverb that several tracks share. Click the plugin
  field of its strip to load one. Click its name to select it, which is where plugins from the
  browser go then, and double-click it to rename it.
- **+ Send** in the strip of a track sends its sound to a bus as well, after its fader. Drag the
  bar to change the level, click the box to turn the send off for a while, and the cross to
  remove it. The track itself always goes to the master.
- Soloing a track silences the other tracks, but not the buses, so it is heard with its reverb.
  Soloing a bus silences the other buses, but not the tracks.
- Drag or click the number below a fader for exact values.

### Automation

**A** next to a track's mute and solo opens a lane below it, with a curve that changes a
parameter while playing. The master has one as well, and so do buses, whose button is in the
mixer. Their lanes are below all tracks.

- Double-click to add a point, drag it to move it, and right-click it to delete it. Points snap
  to the grid if **Snap** is on. Escape cancels a drag. All of this can be undone.
- The button at the left end chooses the parameter: gain, pan, the level of a send, or anything
  that the instrument or the plugin offers. The **A** next to a parameter leads there too, in the
  window of the instrument and in the panel with the plugins.
- A coloured dot marks every control that is automated. While playing, it shows and follows the
  curve, whatever you have set. Your own setting returns when playback stops. Moving the fader
  in the meantime changes that setting.
- **Clear** removes the curve.

The button below the value is the **mode** of the lane. It decides what happens while playing:

| Mode | While playing |
|---|---|
| Off | The curve does nothing |
| Read | The parameter follows the curve |
| Touch | The same, but your movements are recorded while you drag the control |
| Latch | Recorded from your first movement on, until playback stops |
| Write | Recorded all the time, from the start of playback to its end, even if you do not move anything |

To record automation, choose **Touch**, **Latch** or **Write**, press Space, and move the fader or slider. It can be the
one in the timeline, in the mixer, in the panel with the plugins or in the window of an instrument.

- **Automation** in the bar at the bottom has the mode for everything that has no automation yet. With one of these
  three, a parameter gets a lane as soon as you move it while playing. A lane that is there already keeps its own mode.
- What is being recorded is red: the lane, with the curve as it is so far, and the outline of the control. You hear your
  own setting then.
- Only the time that was recorded changes. The rest of the curve stays exactly as it was.
- With the loop on, each round replaces what the last one has recorded.
- One drag with Touch is one step to undo. With Latch and Write, it is everything until playback stops. Undoing it
  while playing also ends the recording. With Write, it begins again with the next start.

### MIDI and instruments

![The notes of a clip in the MIDI editor, and the window of the synthesizer](docs/images/notes.png)

- **Insert new MIDI clip** in the panel on the left, or G, adds a clip of four bars to the
  selected track, at the playhead, and opens its notes in the MIDI editor below the timeline. A
  double click on a MIDI clip opens them again.
- The track needs an instrument to be heard, which a new clip brings along: the **RustyStudio Synth**.
  Its sound goes through the track's effects, fader and sends, like that of a WAV file.
- The field with the ♪ in the row of the track and in the mixer opens the window of the instrument,
  or offers a choice if there is none. Every track has its own window. Another choice of the instrument
  takes the settings of the previous one and its automation with it. Undoing brings them back.
- The synth has four waveforms, an envelope (attack, decay, sustain and release), a low-pass filter
  with cutoff and resonance, and a gain. Notes that sound already follow every change. Type a value
  such as `250 ms` or `1.2 kHz` for an exact one.
- In the MIDI editor, double-click to add a note. Drag it to move it, in time and to other
  pitches, and drag its right end to change its length. Click with Ctrl or Shift to select several.
  The bar above has the velocity of the selected notes. Everything snaps to the same grid as clips,
  and the lines are right below those of the timeline.
- Delete, Ctrl+C, X, V and A, and Escape are for notes after a click into the MIDI editor, and for
  clips after a click into the timeline. Pasted notes begin where the pointer is, or at the
  playhead if it is somewhere else.
- MIDI clips can be moved, trimmed, split, copied and so on like any other. Trimming only hides
  notes. Splitting divides a note that goes on across the split.

**The Sampler** plays one WAV file, once for each note. **Load sample…** in its window chooses it. The
**root note** is the one that sounds like the file, all others are faster and higher or slower and lower.
**Release** is how long a note takes to fade out after it has ended. Any sample rate will do, and stereo
stays stereo. Keep the file in the folder of the project, and it moves along with it. If it is missing, the
track is silent and the window says so.

**Instrument plugins** are in the same list, below the instruments of RustyStudio, and in the browser in the
group **Instruments**. The window of the instrument has all parameters with a slider and an **A** for
automation, and **Editor** opens the plugin's own window, for example to choose a preset. Everything about
the plugin is saved with the project. **Remove instrument** unloads it.

To play and record with a keyboard, choose it in **Settings**, **MIDI Devices**. Then arm a track
with **R**, below its name: it plays what comes from the keyboard. The input of the track, next to **R**, has
to be **MIDI**, which it is as soon as the track has an instrument. Without one, it is **Audio**. The record button in the transport bar
plays from the playhead and records to all tracks that are armed like that. Press it again, pause or stop, to end the recording,
which becomes a clip on each of them. If something is missing, a message above the button says what.
The loop is ignored while recording, and moving the playhead or
changing the tempo ends it.

### Recording audio

1. **Put on headphones.** You hear the input as soon as a track is armed for it. With loudspeakers, the
   microphone picks up what they play, and it howls.
2. Look at **Settings**, **Audio Devices**. The meter there moves when the input hears something.
   - With **WASAPI**, choose the **Input device**. It needs the same sample rate as the output, and is best the
     same device.
   - With **ASIO**, there is nothing to choose: the input comes from the same driver as the output. Which
     microphone that is depends on the driver. For ASIO4ALL, turn it on in its control panel, which opens with a
     click on its icon next to the clock. All inputs that are turned on there are mixed into one.
3. Arm a track with **R**, below its name. Its input, next to **R**, is **Audio** unless you have changed
   it or the track has an instrument. A small meter appears below these buttons.
4. You now hear yourself through the effects, the fader and the sends of the track. That ends when you disarm
   it or choose another input. The recording is always what comes from the device, without any of this. So
   mute the track if you do not want to hear it: it is recorded all the same.
5. Press the **record button**. Playback begins at the playhead, and the track is red while it is recorded.
   Press it again to end the recording. Pausing, stopping, moving the playhead and changing the tempo end it as well.

The recording becomes a clip on every track that was armed for audio when it began, together with one for
every track that has recorded notes. Ctrl+Z removes all of them at once. The WAV file stays: in the folder
`Recordings` next to the project, or in `%APPDATA%\RustyStudio\recordings` if the project has never been
saved. So save it first to have everything in one place: recordings are not copied when the project is saved
later, or somewhere else.

**If recordings are late.** What you play arrives later than it was meant to. RustyStudio leaves out as much at
the beginning of a recording as **Input latency compensation** says in **Settings**, **Audio Devices**. *Auto*
only estimates the latency of the buffers, one of the input and one of the output, which is about 20 ms on our
computer. USB headsets and the shared mode of WASAPI can add about 70 to 80 ms more, which they do not report.
So use *Manual* when recordings land late: on our computer, the right value is about 98 ms. To measure yours,
play a clip with a short click, hold the microphone to the headphones, and record it with *Manual* and 0 ms. The
distance between the two clicks is the value to enter.

**What you hear while monitoring is late as well.** One buffer of the input, about 10 ms, is always kept in
reserve, because there would be gaps in the sound without it. It adds about 10 ms to the latency of monitoring.
ASIO does not need this reserve. If there are plugins that delay the sound, you hear yourself later by as much as
[everything waits for them](#the-delay-of-plugins).

**If you play along to a mix that waits for plugins**, you are later by that time as well, because you hear
everything later. RustyStudio does not take that off. Add it to the input latency compensation with *Manual*, or
bring in such plugins after the recording.

### Plugins

RustyStudio looks for CLAP and VST3 plugins in the usual folders of the system, and also in the folders of
the environment variables `CLAP_PATH` and `VST3_PATH`. It can use effects with one mono or stereo input
and output, and instruments with one such output. What this section says is about effects. See
[above](#midi-and-instruments) for instruments.

It does so when it starts for the first time, and remembers the result in
`%APPDATA%\RustyStudio\plugins.ron`. After installing or updating plugins, press **Rescan** in the browser.
Plugins that have been removed from the computer disappear from the list by themselves.

- Double-click a plugin in the browser to add it to the selected track or bus, or click the empty field of
  any track or bus and choose one. With the **+** next to the instrument, you add another one.
- A track or bus can have up to 8 effects. They are on top of each other, and the sound goes through them from
  the top to the bottom. A track gets higher by itself to show all of them. If you have chosen a lower
  height, the last field has a menu with the rest.
- Click the name of an effect to open its own window, or to bring it to the front. While it is open, there is an
  **X** next to the name, which closes the window. The plugin stays loaded.
- Right-click an effect to **bypass** it, to move it up or down, to see its parameters, or to **unload** it. All of
  this can be undone.
- V shows the panel **Plugins** with a card for every plugin in use. Click a card to select its track
  or bus and see its parameters, with a slider and an **A** for automation each.
- The windows of several plugins can be open at once, and stay in front of RustyStudio. The bar **Open
  plugins** above the transport has an entry for each of them: click it to bring the window to the front, or
  its **X** to close the window. The plugin stays loaded.
- Each card has the delay of the plugin and that of its whole track or bus, see
  [below](#the-delay-of-plugins).

Each file is scanned in a process of its own, so a plugin that crashes or hangs only ends up in
the list of skipped plugins, in **Settings**, **Plugins**. That protects the scan only: a plugin that
is loaded runs inside RustyStudio, and takes it down if it crashes.

#### The delay of plugins

Some plugins need a moment before their sound comes out again, because they look ahead or work on larger blocks.
RustyStudio makes up for that: every track, send and bus waits for the slowest path, so that everything is heard at
the same time. You need not do anything for it.

- The button at the top right shows the **total latency**, which is that of the audio device and that of the
  plugins. Its window has both numbers.
- Each card in the panel **Plugins** shows the delay of the plugin, and that of its whole track or bus.
- RustyStudio asks each plugin when it is loaded, and again when the plugin reports a change. If one does not, the
  button **Refresh latency** (⟲) on its card restarts it and asks again.
- **At most 250 ms are made up for.** If plugins on one path take longer, RustyStudio warns you, and what goes through
  them is heard too late.
- When a delay changes while playing, the track or bus in question fades out for a moment and comes back in time.
  The others go on.
- A plugin that is bypassed keeps its delay, so that turning it on and off moves nothing. Unload it to get rid of
  the delay.
- Automation follows the sound, also behind plugins with a delay.

### Projects

The **File** menu and the tab **Projects** open, save and create projects. A project file ends in
`.rustudio`. It is a text file that contains everything but the audio, to which it only refers.

- A star in the title of the window means that there are changes that have not been saved. Quitting,
  or opening something else, asks what to do with them.
- Keep WAV files in the folder of the project or below it, and the whole folder can be moved or
  copied. Files somewhere else are found by their full path.
- If a file or a plugin is not there any more, the project opens without it and says so. A clip
  without its file has a red outline and is silent. Saving a project without one of its plugins
  loses the settings of that plugin.
- Plugins stop for a moment while their settings are saved. That can be heard during playback, also
  when a copy is made in the background.

Two minutes after a change, RustyStudio saves a copy in a folder of its own, and never touches the
project itself. After a crash, it offers this copy when it starts. The time can be changed in
**Settings**, **General**, and **File Locations** shows the folders.

### Updates

When RustyStudio starts, it asks GitHub for the latest [release](https://github.com/grogas7/RustyStudio/releases).
This happens in the background. Without an internet connection, nothing happens at all. If there is a newer version,
RustyStudio tells you what is new:

- **Update now** downloads the installer for Windows. You can cancel that at any time.
- **Skip this version** never mentions this version again.
- **Remind me later** asks again the next time that RustyStudio starts.

After the download, RustyStudio compares the checksum of the installer with the one in `SHA256SUMS.txt` of the
release. If it is not the same, the installer is deleted. If a release has no such file, RustyStudio says that the
installer could not be verified, and leaves the decision to you.

Then it asks whether to continue. If the project has unsaved changes, you can save it first. **Installing needs the
rights of an administrator**, so Windows asks for the permission. It names an unknown publisher, because RustyStudio
is not signed. If you say no, nothing changes. Otherwise RustyStudio closes, the new version is installed, and it
starts by itself. If something goes wrong, the old version starts again and says what has happened.

You can also use **Check for Updates…** in the Help menu, or **Check now** in **Settings**, **General**. The check at
the start can be turned off there. Installers are kept in `%APPDATA%\RustyStudio\updates`, but only the latest one.

A copy of RustyStudio that was never installed, such as one that you have built yourself, can do this too. The update
is installed like any other, and the copy stays as it is.

## Known limitations

The most important ones:

- Audio is recorded in mono, from one input for all tracks. There is no recording in a loop, over a part of a
  clip, or in several takes.
- The automatic compensation of the latency is often too small, see [Recording audio](#recording-audio).
- There is no resampling. Files and the audio input need the sample rate of the output.
- If the input and the output are different devices, their clocks drift apart, which may be heard as a click
  every now and then.
- Undoing a recording leaves its WAV file on the disk.
- Instruments only get notes with their velocity: no pitch bend, no sustain pedal and no other controllers.
- The Sampler has a single sample for all notes, without a loop.
- A track or bus can have at most 8 effect plugins.
- A plugin that crashes takes RustyStudio down with it.
- The delay of plugins is made up for, but only up to 250 ms, and it makes monitoring later as well.
- Many VST3 plugins only look at the last value of automation in each block of audio, so fast curves can be heard as
  small steps there.
- VST3 plugins and the windows of plugins need Windows.
- Arming a track, the height of tracks, and what you change in the own window of a plugin cannot be undone.
- The own windows of plugins are not recorded as automation either.
- Updates can only be installed on Windows, and there is no way back to the old version from within RustyStudio.

[Known issues](docs/KNOWN_ISSUES.md) has all of them, the [roadmap](docs/ROADMAP.md) what is planned,
and the [changelog](CHANGELOG.md) what has changed.

## Build from source

Requires [Rust](https://rustup.rs) 1.95 or newer, and Visual Studio's C++ tools.

```sh
cargo build --workspace
cargo test --workspace
cargo run --release                   # opens the window with a new project
cargo run --release -- song.rustudio # opens a project
cargo run --release -- file.wav       # puts a WAV file on the first track
```

Started with `cargo run`, RustyStudio also looks for plugins in the folders `third_party/clap` and
`third_party/vst3`, see `.cargo/config.toml`. Git ignores them. They are for trying out plugins without
installing them. The hosting of instruments was tested with [Dexed](https://github.com/asb2m10/dexed) 1.1.1,
a free synthesizer in both formats, whose files `Dexed.clap` and `Dexed.vst3` can simply be put there.

### With ASIO

ASIO is an optional feature, because it needs the ASIO SDK and libclang. This script downloads both
into the folder `third_party`, which Git ignores, and compares their hashes:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-asio.ps1
cargo run --release --features asio
```

### Installer

`scripts/build-msi.ps1` builds the installer for Windows with [WiX 5](https://wixtoolset.org). GitHub
does the same for every version, see `.github/workflows/release.yml`.

### macOS (future and untested)

macOS is not supported yet. The program can be compiled there with the command line tools of Xcode, and
its automatic tests have passed, but nobody has used it on a real Mac. VST3 plugins and the windows of
plugins do not work there, and shortcuts use Cmd in place of Ctrl.

`scripts/package-macos.sh` is meant to build the future package, and has never run. That package will not
be signed either, so macOS will refuse to open it at first:

- **Up to macOS 14**: right-click RustyStudio in Applications, choose **Open**, and then **Open** again.
- **macOS 15 and newer**: try to open it once. Then go to **System Settings**, **Privacy & Security**,
  scroll down to the message about RustyStudio, and click **Open Anyway**.

### For developers

[CLAUDE.md](CLAUDE.md) describes how the program is built up, and
[PERFORMANCE.md](docs/PERFORMANCE.md) how fast it is and how that is measured.
`cargo run -- --headless [file.wav]` measures the latency without a window.

## License

RustyStudio is free software: you can redistribute it and modify it under the terms of the
[GNU General Public License](LICENSE), version 3 or any later version.

The packages for Windows contain code of the **ASIO SDK** by Steinberg, which is used under its GPLv3
option. As a whole, they are therefore distributed under version 3 of the license. The SDK itself is
not part of this repository. ASIO and VST are trademarks of Steinberg Media Technologies GmbH.

RustyStudio would not exist without [egui](https://github.com/emilk/egui),
[cpal](https://github.com/RustAudio/cpal), [clack](https://github.com/prokopyl/clack),
[vst3](https://github.com/coupler-rs/vst3-rs), and many others. The packages contain a list of all of
them with their licenses.
