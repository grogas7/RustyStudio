# Colour schemes

A scheme is a handful of values. RustyStudio derives every colour of its window from them, so nothing is left
behind when one of them changes. The editor is in **Settings**, **Appearance**, **Show editor…**, and behind the
palette on the Welcome page.

## What the values do

| Value | Range | What it changes |
|---|---|---|
| **Hue** | 0 to 360 | The tint of everything that is not an accent: panels, lanes, buttons, lines and, a little, text. 0 is red, 120 green, 240 blue, and 360 red again. The colours of the tracks begin a quarter of the colour wheel after it. |
| **Saturation** | 0 to 100 | How much of that tint there is. Bright colours get less of it than dark ones. It also makes the colours of tracks a little stronger. |
| **Background** | 0 to 100 | How bright panels are. Up to 49 the scheme is dark with bright text, from 50 on it is light with dark text. In between there is a jump, because no text could be read on a medium grey. |
| **Highlights** | 0 to 100 | How far headers, buttons, lines and text stand out from the panels. |
| **Vividness** | 0 to 100 | Mixes accents, meters and the colours of tracks with grey. At 100, accents are exactly as chosen. |
| **Primary Accent** | a colour | Outlines, switches that are on, selected clips, automation, the loop, pressed buttons and selected text. |
| **Secondary Accent** | a colour | Active tabs and entries in menus and lists, the main button of a question, and headings. Its hue and strength count. How bright it is follows from where it is used, so that text can be read on it. |
| **Tracks** | 16 colours | The colours of tracks and their clips. They follow from Hue, Saturation and Vividness, unless you choose one yourself. |

## Where the colours of the window come from

Every colour has a *lightness*: the grey between black (0) and white (1) that looks as bright. All surfaces have
the hue and the saturation of the scheme, and differ only in their lightness.

- **Panels** have that of Background: 0 to 0.35 in a dark scheme, 0.62 to 1 in a light one.
- **Raised surfaces** are a step away from the panels, towards the text. At Highlights 75, the steps are 0.065 for the
  headers of tracks, 0.1 for buttons, 0.155 for the rows Marker, Tempo and Master, 0.17 for what the pointer is on, and
  0.235 for lines between parts of the window. Highlights makes all of them shorter (down to 30%) or longer (up to 154%).
- **Sunken surfaces** are a part of the way from the panels to black, or to white in a light scheme: the menu bar and
  the lists at the sides, the space behind the tracks, and above all displays, meters and text fields.
- **Text** has a contrast of at least 4.5 to everything that is behind it, and weak text one of 3. This is checked for
  all positions of the sliders. On accents, text is white or black, whichever can be read.
- **Green and red** keep their hue, because they have a meaning: playing, levels and ticks, and recording, missing
  files and errors. Only their lightness and strength follow the scheme.

The code is in `crates/rustystudio-ui/src/theme/derive.rs`.

## The schemes that come with RustyStudio

| | Hue | Saturation | Background | Highlights | Vividness | Primary | Secondary |
|---|---|---|---|---|---|---|---|
| **Waveform Dark** | 266 | 15 | 15 | 75 | 100 | `#a855f7` | `#b87cbb` |
| **Midnight Blue** | 220 | 60 | 16 | 75 | 100 | `#4d8dff` | `#6c9bef` |
| **Light** | 264 | 20 | 83 | 75 | 100 | `#8a3fe0` | `#8d5592` |
| **High Contrast** | 220 | 0 | 0 | 100 | 100 | `#ffd400` | `#4ba3ff` |

## Files

The button with the disk saves a scheme as a `.rustyscheme` file, and the one with the folder loads it. That is a
small text file, which can also be written by hand. What is missing in it is as in Waveform Dark. `track_colors`
only has the colours that were chosen in the editor, with their numbers from 1 to 16.

```ron
(
    rustyscheme: 1,
    scheme: (
        hue: 200,
        saturation: 40,
        background: 12,
        highlights: 80,
        vividness: 90,
        primary: "#2dd4bf",
        secondary: "#4f8fd0",
        track_colors: {
            1: "#ff8800",
        },
    ),
)
```
