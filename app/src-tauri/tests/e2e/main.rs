//! Runs the real app from recorded audio to inserted text, with nobody speaking or clicking.
//!
//! `scripts/check e2e` builds and runs this. The audio is synthetic and the cloud is on localhost, so it
//! needs no account, secrets or network. See `desktop.rs` for why any number of runs can overlap.
//! `--hold` keeps the app open for ten minutes to drive its windows with a browser tool.

#[cfg(windows)]
mod cloud;
#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod page;

#[cfg(not(windows))]
fn main() {
    println!("e2e: skipped. macOS has one clipboard and one focused app for the whole login.");
}

#[cfg(windows)]
fn main() -> anyhow::Result<std::process::ExitCode> {
    let code = desktop::isolated(check::run)?;
    Ok(u8::try_from(code).unwrap_or(1).into())
}

#[cfg(windows)]
mod check {
    use std::fs::File;
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, ensure};
    use duma_core::history;
    use duma_core::paths::Paths;
    use serde_json::{Value, json};

    use crate::cloud::Cloud;
    use crate::desktop::Field;
    use crate::page::{self, Page};

    const COPIED: &str = "what the user copied earlier";
    /// Without punctuation Duma waits for cleanup however long it takes.
    const SPOKEN: &str = "hello from the the recording";
    const POLISHED: &str = "Hello from the recording.";
    const SPEAKING: Duration = Duration::from_millis(400);

    /// Retries until `attempt` works, and reports its last error if it never does.
    fn wait<T>(what: &str, mut attempt: impl FnMut() -> Result<T>) -> Result<T> {
        let started = Instant::now();
        loop {
            match attempt() {
                Ok(value) => return Ok(value),
                Err(error) if started.elapsed() > Duration::from_secs(60) => {
                    return Err(error.context(format!("timed out waiting for {what}")));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    struct App {
        process: Child,
        paths: Paths,
        field: Field,
        /// A second field to paste into, for reading the clipboard.
        probe: Field,
        cloud: Cloud,
        finished: usize,
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    impl App {
        fn start(data: &Path, microphone: &Path, cloud: &Cloud, field: Field) -> Result<Self> {
            let replay = json!({
                "api": cloud.api, "realtime": cloud.realtime,
                "microphone": microphone, "field": field.0,
            });
            let mut app = Self {
                process: Command::new(env!("CARGO_BIN_EXE_duma"))
                    .env("DUMA_DATA_DIR", data)
                    .env("DUMA_REPLAY", replay.to_string())
                    .env(
                        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                        "--remote-debugging-port=0",
                    )
                    .stdin(Stdio::piped())
                    .spawn()?,
                paths: Paths {
                    root: data.to_owned(),
                },
                field,
                probe: Field::open()?,
                cloud: cloud.clone(),
                finished: 0,
            };
            app.finished = app.logged("run_completed").map_or(0, |all| all.len());
            Ok(app)
        }

        /// Every `name` event in the log so far.
        fn logged(&self, name: &str) -> Result<Vec<Value>> {
            let mut events = Vec::new();
            for log in std::fs::read_dir(self.paths.logs())? {
                events.extend(
                    std::fs::read_to_string(log?.path())?
                        .lines()
                        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                        .filter(|event| event["event"] == name),
                );
            }
            Ok(events)
        }

        /// Puts the cursor in a field holding `text` and something of the user's on the clipboard.
        fn focus(&self, text: &str, selection: (usize, usize)) -> Result<()> {
            self.field.set(text, selection);
            duma_core::platform::set_clipboard_text(COPIED)
        }

        fn key(&mut self, key: &str) -> Result<()> {
            let input = self.process.stdin.as_mut().context("no stdin")?;
            writeln!(input, "{key}").context("the app is not running")
        }

        fn press(&mut self, shortcut: &str) -> Result<()> {
            let before = self.logged("shortcut_pressed").map_or(0, |all| all.len());
            let mut sent: Option<Instant> = None;
            wait(shortcut, || {
                // Duma ignores presses made while it settles after the last run, so press again.
                if sent.is_none_or(|at| at.elapsed() > Duration::from_secs(3)) {
                    self.key(&format!("+{shortcut}"))?;
                    sent = Some(Instant::now());
                }
                let pressed = self.logged("shortcut_pressed")?.len();
                ensure!(pressed > before, "Duma did not react");
                Ok(())
            })
        }

        /// Waits for the next run to finish.
        fn finished(&mut self) -> Result<Value> {
            let run = wait("the run to finish", || {
                let run = self.logged("run_completed")?.into_iter().nth(self.finished);
                run.context("still running")
            })?;
            self.finished += 1;
            Ok(run)
        }

        /// Holds the shortcut for a moment of the recording.
        fn dictate(&mut self) -> Result<Value> {
            self.press("dictate")?;
            std::thread::sleep(SPEAKING);
            self.key("-dictate")?;
            self.finished()
        }

        fn clipboard(&self) -> String {
            self.probe.set("", (0, 0));
            self.probe.paste();
            self.probe.text()
        }

        /// The check everything else relies on: the right text is in the field, Duma saw it arrive and
        /// the clipboard is back to what the user had.
        fn inserted(&self, run: &Value, expected: &str) -> Result<()> {
            let text = self.field.text();
            ensure!(
                text == expected,
                "the field holds {text:?}, not {expected:?}"
            );
            let outcome = &run["run"]["outcome"];
            let paste = &outcome["delivery"]["paste_outcome"];
            ensure!(paste == "Confirmed", "Duma did not confirm: {outcome}");
            let clipboard = self.clipboard();
            ensure!(clipboard == COPIED, "the clipboard holds {clipboard:?}");
            Ok(())
        }
    }

    /// Two seconds of noise. Every stretch differs, so dropped or reordered audio can't go unnoticed.
    fn recording(path: &Path) -> Result<Vec<i16>> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 24_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut wav = hound::WavWriter::create(path, spec)?;
        let mut state = 1u32;
        let mut samples = Vec::new();
        for _ in 0..48_000 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let sample = i16::try_from(state >> 18)?;
            wav.write_sample(sample)?;
            samples.push(sample);
        }
        wav.finalize()?;
        Ok(samples)
    }

    fn passed(step: &str) {
        println!("e2e: ok   {step}");
    }

    pub(crate) fn run() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let microphone = temp.path().join("microphone.wav");
        let recorded = recording(&microphone)?;
        let data = temp.path().join("data");
        let cloud = Cloud::start()?;
        cloud.script().transcript = SPOKEN.into();
        cloud.script().answer = Some(POLISHED.into());
        let field = Field::open()?;
        let mut app = App::start(&data, &microphone, &cloud, field)?;
        let port = wait("the app window", || page::port(&data))?;

        {
            // Overlapping runs share one hidden clipboard, so they take turns pasting.
            let turn = File::create(std::env::temp_dir().join("duma-e2e.lock"))?;
            turn.lock()?;
            dictate(&mut app, &recorded)?;
            spell_check(&mut app)?;
            overlap(&mut app)?;
            cancel(&mut app)?;
            stalled_polish(&mut app)?;
            wrong_text(&mut app)?;
        }

        let shot = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("history.png");
        wait("History to show the dictation", || {
            let mut page = Page::open(port, "/")?;
            let text = page.text()?;
            ensure!(text.contains(POLISHED), "History shows {text:?}");
            page.screenshot(&shot)
        })?;
        passed(&format!("History shows the result: {}", shot.display()));

        drop(app);
        let mut app = App::start(&data, &microphone, &cloud, field)?;
        {
            let turn = File::create(std::env::temp_dir().join("duma-e2e.lock"))?;
            turn.lock()?;
            restart(&mut app)?;
        }
        if std::env::args().any(|arg| arg == "--hold") {
            let port = wait("the app window", || page::port(&data))?;
            println!(
                "e2e: open for ten minutes at http://127.0.0.1:{port} (Chrome DevTools Protocol)"
            );
            std::thread::sleep(Duration::from_mins(10));
        }
        Ok(())
    }

    fn dictate(app: &mut App, recorded: &[i16]) -> Result<()> {
        app.focus("Before. ", (8, 0))?;
        let run = app.dictate()?;
        app.inserted(&run, &format!("Before. {POLISHED}"))?;
        let script = app.cloud.script();
        // Converting to float and back can move a sample by one.
        let same = script
            .heard
            .iter()
            .zip(recorded)
            .all(|(a, b)| a.abs_diff(*b) <= 1);
        ensure!(
            script.heard.len() > 2_400 && same,
            "transcription received {} samples that differ from the recording",
            script.heard.len()
        );
        let sent = &script.polish["text"];
        ensure!(sent == SPOKEN, "polish received {sent}");
        drop(script);
        passed("dictation: the recording was transcribed, polished and inserted");
        Ok(())
    }

    fn spell_check(app: &mut App) -> Result<()> {
        app.cloud.script().answer = Some("the".into());
        app.focus("Fix teh word", (4, 3))?;
        app.press("spell_check")?;
        let run = app.finished()?;
        app.inserted(&run, "Fix the word")?;
        passed("spell check: only the selection was replaced");
        Ok(())
    }

    fn overlap(app: &mut App) -> Result<()> {
        app.focus("Fix teh", (4, 3))?;
        app.press("dictate")?;
        app.press("spell_check")?;
        let run = app.finished()?;
        app.inserted(&run, "Fix the")?;
        app.cloud.script().answer = Some(POLISHED.into());
        app.key("-dictate")?;
        let run = app.finished()?;
        app.inserted(&run, &format!("Fix the {POLISHED}"))?;
        passed("overlap: a spell check landed while the microphone was live");
        Ok(())
    }

    fn cancel(app: &mut App) -> Result<()> {
        app.focus("Untouched", (9, 0))?;
        app.press("dictate")?;
        app.press("cancel")?;
        let run = app.finished()?;
        let outcome = &run["run"]["outcome"];
        ensure!(outcome["status"] == "cancelled", "not cancelled: {outcome}");
        let text = app.field.text();
        ensure!(
            text == "Untouched",
            "cancelling changed the field to {text:?}"
        );
        let clipboard = app.clipboard();
        ensure!(clipboard == COPIED, "cancelling left {clipboard:?} copied");
        passed("cancel: nothing was inserted");
        Ok(())
    }

    fn stalled_polish(app: &mut App) -> Result<()> {
        app.cloud.script().transcript = "Nobody cleaned this up.".into();
        app.cloud.script().answer = None;
        app.focus("", (0, 0))?;
        let run = app.dictate()?;
        app.inserted(&run, "Nobody cleaned this up.")?;
        app.cloud.script().transcript = SPOKEN.into();
        app.cloud.script().answer = Some(POLISHED.into());
        passed("timeout: the transcript was inserted when cleanup stalled");
        Ok(())
    }

    /// Proves the check can fail, and that Duma doesn't claim a paste it could not verify.
    fn wrong_text(app: &mut App) -> Result<()> {
        app.focus("", (0, 0))?;
        app.field.garble(true);
        let run = app.dictate()?;
        app.field.garble(false);
        let result = app.inserted(&run, POLISHED);
        ensure!(result.is_err(), "the check accepted the wrong text");
        let paste = &run["run"]["outcome"]["delivery"]["paste_outcome"];
        ensure!(
            paste == "Unverified",
            "Duma reported {paste} for the wrong text"
        );
        passed("wrong text: the check failed as it should, and Duma reported it unverified");
        Ok(())
    }

    fn restart(app: &mut App) -> Result<()> {
        let listed = history::recent(&app.paths)?;
        ensure!(
            listed.len() == 6,
            "History kept {} of 6 results",
            listed.len()
        );
        app.focus("", (0, 0))?;
        app.press("paste_last")?;
        let run = app.finished()?;
        let text = app.field.text();
        ensure!(text == POLISHED, "Paste last inserted {text:?}: {run}");
        passed("restart: History survived and Paste last recovered the result");
        Ok(())
    }
}
