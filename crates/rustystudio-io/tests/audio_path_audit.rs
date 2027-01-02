//! Reads the source of everything that the audio callback calls, and fails if it contains
//! anything that can panic.
//!
//! A panic on the audio thread ends the sound for good, and may take the whole program with it. No
//! test can prove that there is none, so this looks for whatever could lead to one instead. It is
//! a simple search for text, not for what is really called. That is why it looks at whole files,
//! including their parts for the control thread, which are held to the same standard.
//!
//! # What can still panic, and why it does not
//!
//! The search cannot see these, so they were checked by hand:
//!
//! - **Division of whole numbers by zero.** There are two kinds in the callback: by constants such as 2,
//!   and by the number of channels in `EngineCallback::process`, which is at least 1 from
//!   `PlaybackEngine::start` on. All others are divisions of floating-point numbers, which do not
//!   panic.
//! - **Overflow of whole numbers.** It only panics in debug builds, and wraps around in release
//!   builds. Positions are added with `saturating_add` where they come from the user, and
//!   `Project` and `EditCommand` limit how late anything can be. The differences in `overlap` and
//!   `Segments` are of numbers that were just compared. The counters (`steady_time`, the notes of
//!   the synthesizer) would take centuries to get there.
//! - **Blocks of zero length** (`chunks` and the like). See [`ALLOWED`]: the sizes are constants or
//!   at least 1.
//! - **Limits in the wrong order** (`clamp`). Only constants are accepted, which are in order.
//! - **Other crates.** The queues of `rtrb` and `triple_buffer` return errors instead of panicking.
//!   `clack-host` is used in the way that its types allow. `vst3` is made of plain bindings.
//! - **Plugins.** They are foreign code, and can do anything. Isolating them is out of scope.
//!
//! What it does not look for is memory: `rt_safety.rs` proves that nothing is allocated.

use std::fs;
use std::path::Path;

/// Everything that runs on the audio thread is in these files, starting from the callback in
/// `engine.rs`, which `backend.rs` gives to the device. The two about MIDI also run on the thread of
/// the MIDI driver, and the one about the audio input on that of the input device.
const FILES: [&str; 28] = [
    "rustystudio-io/src/audio/engine.rs",
    "rustystudio-io/src/audio/backend.rs",
    "rustystudio-io/src/audio/input.rs",
    "rustystudio-io/src/audio/recorder.rs",
    "rustystudio-core/src/mixer.rs",
    "rustystudio-core/src/mixer/clock.rs",
    "rustystudio-core/src/mixer/compensation.rs",
    "rustystudio-core/src/mixer/notes.rs",
    "rustystudio-core/src/mixer/model.rs",
    "rustystudio-core/src/master.rs",
    "rustystudio-core/src/automation.rs",
    "rustystudio-core/src/input.rs",
    "rustystudio-core/src/arrangement.rs",
    "rustystudio-core/src/instrument.rs",
    "rustystudio-core/src/instrument/ramp.rs",
    "rustystudio-core/src/instrument/sampler.rs",
    "rustystudio-core/src/instrument/synth.rs",
    "rustystudio-core/src/message.rs",
    "rustystudio-core/src/midi.rs",
    "rustystudio-io/src/midi.rs",
    "rustystudio-core/src/plugin/mod.rs",
    "rustystudio-core/src/plugin/notes.rs",
    "rustystudio-core/src/plugin/slot.rs",
    "rustystudio-core/src/plugin/params.rs",
    "rustystudio-core/src/plugin/suspension.rs",
    "rustystudio-core/src/plugin/clap.rs",
    "rustystudio-core/src/plugin/vst3/mod.rs",
    "rustystudio-core/src/plugin/vst3/host.rs",
];

/// What is not wanted, as it is written in the source.
const FORBIDDEN: [&str; 30] = [
    ".unwrap()",
    ".expect(",
    ".unwrap_err()",
    ".expect_err(",
    ".unwrap_unchecked(",
    "panic!",
    "unreachable!",
    "todo!",
    "unimplemented!",
    "assert!",
    "assert_eq!",
    "assert_ne!",
    // Of slices whose lengths have to fit.
    ".copy_from_slice(",
    ".clone_from_slice(",
    ".swap_with_slice(",
    ".split_at(",
    ".split_at_mut(",
    ".swap(index",
    ".swap_remove(",
    ".remove(index",
    ".drain(",
    ".chunks(",
    ".chunks_mut(",
    ".chunks_exact(",
    ".rchunks(",
    ".windows(",
    ".step_by(",
    // Of values that may be borrowed or locked already.
    ".borrow()",
    ".borrow_mut()",
    ".clamp(",
];

/// The exceptions, with the reason why they are none. Each stands for all places in its file that
/// contain this text.
const ALLOWED: [(&str, &str, &str); 17] = [
    (
        "engine.rs",
        ".chunks_mut(MAX_BLOCK_FRAMES * self.channels)",
        "a constant, and at least one channel",
    ),
    (
        "engine.rs",
        ".chunks_mut(self.channels)",
        "at least one channel, see `PlaybackEngine::start`",
    ),
    ("engine.rs", ".chunks(2)", "a constant"),
    (
        "backend.rs",
        ".chunks_mut(scratch.len().max(1))",
        "at least 1",
    ),
    (
        "input.rs",
        ".chunks_exact(channels)",
        "at least one channel, see `InputSender::send`",
    ),
    ("input.rs", ".chunks(scratch.len().max(1))", "at least 1"),
    ("synth.rs", ".chunks_mut(STRIDE)", "a constant"),
    ("sampler.rs", ".chunks_mut(STRIDE)", "a constant"),
    ("plugin/mod.rs", ".step_by(max)", "at least 1"),
    (
        "clap.rs",
        ".chunks_mut(self.max_block_size",
        "at least 1, see `ClapSlot::from_entry`",
    ),
    (
        "clap.rs",
        ".chunks(self.max_block_size)",
        "at least 1, see `ClapSlot::from_entry`",
    ),
    ("clap.rs", ".chunks_mut(2)", "a constant"),
    (
        "vst3/mod.rs",
        ".chunks_mut(self.max_block_size",
        "at least 1, see `Vst3Slot::from_factory`",
    ),
    (
        "vst3/mod.rs",
        ".chunks(self.max_block_size)",
        "at least 1, see `Vst3Slot::from_factory`",
    ),
    ("vst3/mod.rs", ".chunks_mut(2)", "a constant"),
    (
        "arrangement.rs",
        ".chunks(PEAK_FRAMES)",
        "a constant, and only on the control thread",
    ),
    (
        "model.rs",
        ".remove(index)",
        "only on the control thread, with an index that was just found",
    ),
];

/// The source without comments, the contents of strings, attributes, and everything that only
/// exists in tests. Lines keep their numbers.
fn code(source: &str) -> String {
    let source = without_text(source);
    let mut result = String::new();
    let mut lines = source.lines();
    while let Some(line) = lines.next() {
        let start = line.trim_start();
        if start.starts_with("#[cfg(") && start.contains("test") && !start.contains("not(test") {
            skip_item(&mut lines, &mut result);
        } else if !start.starts_with("#[") && !start.starts_with("#!") {
            result.push_str(line);
        }
        result.push('\n');
    }
    result
}

/// Skips what an attribute is about: up to the end of its braces, or up to a semicolon.
fn skip_item<'a>(lines: &mut impl Iterator<Item = &'a str>, result: &mut String) {
    let mut depth = 0;
    for line in lines {
        result.push('\n');
        let more_attributes = depth == 0 && line.trim_start().starts_with("#[");
        for letter in line.chars() {
            match letter {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
        }
        let ends = line.contains('}') || line.trim_end().ends_with([';', ',']);
        if depth == 0 && ends && !more_attributes {
            return;
        }
    }
}

/// Removes comments and the contents of strings and characters.
fn without_text(source: &str) -> String {
    let mut result = String::new();
    let mut letters = source.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '/' if letters.peek() == Some(&'/') => {
                for letter in letters.by_ref() {
                    if letter == '\n' {
                        result.push('\n');
                        break;
                    }
                }
            }
            '"' => {
                result.push_str("\"\"");
                while let Some(letter) = letters.next() {
                    match letter {
                        '\\' => {
                            if letters.next() == Some('\n') {
                                result.push('\n');
                            }
                        }
                        '"' => break,
                        '\n' => result.push('\n'),
                        _ => {}
                    }
                }
            }
            // A character, unless it is a lifetime.
            '\'' => {
                let mut ahead = letters.clone();
                let first = ahead.next();
                let second = ahead.next();
                if first == Some('\\') || second == Some('\'') {
                    result.push_str("''");
                    let mut is_escaped = false;
                    for letter in letters.by_ref() {
                        match letter {
                            '\\' if !is_escaped => is_escaped = true,
                            '\'' if !is_escaped => break,
                            _ => is_escaped = false,
                        }
                    }
                } else {
                    result.push(letter);
                }
            }
            _ => result.push(letter),
        }
    }
    result
}

/// Whether a line takes an element or a part out of something with square brackets, which panics
/// if it is not there. Arrays and types look different: nothing is right in front of them.
fn has_index(line: &str) -> bool {
    let letters: Vec<char> = line.chars().collect();
    letters.windows(2).any(|pair| {
        let [before, bracket] = pair else {
            return false;
        };
        *bracket == '[' && (before.is_alphanumeric() || matches!(before, '_' | ')' | ']' | '?'))
    })
}

/// Whether the limits of a `clamp` are constants, which are written in capitals or as numbers.
fn has_constant_limits(line: &str) -> bool {
    line.split(".clamp(").skip(1).all(|rest| {
        let limits = rest.split(')').next().unwrap_or_default();
        limits
            .chars()
            .all(|letter| !letter.is_lowercase() && letter != '(')
    })
}

/// What is wrong with a file, as `line: text`.
fn findings(name: &str, source: &str, used: &mut Vec<usize>) -> Vec<String> {
    let mut found = Vec::new();
    for (number, line) in (1..).zip(code(source).lines()) {
        let mut rest = line.to_owned();
        for (index, (file, text, _)) in ALLOWED.iter().enumerate() {
            if name.ends_with(file) && rest.contains(text) {
                rest = rest.replace(text, "");
                used.push(index);
            }
        }
        let is_forbidden = |text: &&str| match *text {
            ".clamp(" => rest.contains(".clamp(") && !has_constant_limits(&rest),
            text => rest.contains(text),
        };
        if FORBIDDEN.iter().any(is_forbidden) || has_index(&rest) {
            found.push(format!("{name}:{number}: {}", line.trim()));
        }
    }
    found
}

#[test]
fn nothing_on_the_way_of_the_audio_can_panic() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut used = Vec::new();
    let mut found = Vec::new();
    for file in FILES {
        let source = fs::read_to_string(crates.join(file)).unwrap();
        found.extend(findings(file, &source.replace("\r\n", "\n"), &mut used));
    }
    assert!(
        found.is_empty(),
        "these could panic on the audio thread:\n{}",
        found.join("\n")
    );
    // Whatever is not needed any more would only hide something new.
    for (index, (file, text, _)) in ALLOWED.iter().enumerate() {
        assert!(used.contains(&index), "{file} does not contain {text}");
    }
}

/// The search itself has to work, or the test above would always pass.
#[test]
fn the_search_finds_what_it_is_looking_for() {
    let mut used = Vec::new();
    let mut check = |line: &str| findings("a.rs", line, &mut used).len();
    for bad in [
        "let a = b.unwrap();",
        "let a = b\n    .expect(\"always\");",
        "panic!(\"no\");",
        "debug_assert!(a > 0);",
        "assert_eq!(a, b);",
        "let a = values[index];",
        "let a = &values()[..3];",
        "let a = matrix[1][2];",
        "a.copy_from_slice(b);",
        "for a in b.chunks(size) {}",
        "let a = b.clamp(low, HIGH);",
        "let c = '['; a[0] = 1;",
        "let a: &'static str = names[0];",
    ] {
        assert!(check(bad) > 0, "{bad}");
    }
    for good in [
        "// a.unwrap() is bad, and so is a[0]",
        "let a = \"values[0].unwrap()\";",
        "let a = \"\\\"values[0]\";",
        "let a: [f32; 2] = [0.0; 2];",
        "let [left, right] = frame;",
        "fn a(b: &mut [[f32; 2]]) -> Vec<[u8; 4]> {}",
        "#[derive(Debug)]",
        "let a = b.unwrap_or_default();",
        "let a = b.clamp(-1.0, 1.0).clamp(MIN, MAX);",
        "let a = vec![0; 4];",
        "#[cfg(test)]\nmod tests {\n    fn a() { b.unwrap(); }\n}\nlet a = 1;",
        "#[cfg(test)]\nmod tests;",
    ] {
        assert_eq!(check(good), 0, "{good}");
    }
    assert_eq!(check("#[cfg(test)]\nfn a() {\n    b[0];\n}\nc[0];"), 1);
}
