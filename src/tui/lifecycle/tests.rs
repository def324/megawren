#[path = "../../../tests/support/pty.rs"]
mod pty;

use super::*;
use pty::{Pty, terminal_flags};
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

impl Pty {
    fn new(mode: &str, fixture: &std::path::Path) -> Self {
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--ignored",
            "--exact",
            "tui::lifecycle::tests::application_child",
            "--nocapture",
        ])
        .env("MEGAWREN_UI_TEST_CASE", mode)
        .env("MEGAWREN_UI_TEST_DIR", fixture);
        let confirmation = if mode == "force" {
            "Interrupted; private working files"
        } else {
            "Terminal restored"
        };
        Self::spawn(cmd, Some((28, 110)), confirmation)
    }
}

const FIXTURE: &str = "  synthetic pässphrase  ";
const SYNTHETIC_SESSION: &[u8] = b"offline lifecycle test session, no real account";

#[test]
fn dont_save_is_the_default_and_skips_the_passphrase() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("save-choice", fixture.path());
    p.until("Don’t save");
    p.type_bytes(b"\r");
    p.finish(0);
    assert!(!String::from_utf8_lossy(&p.output).contains("(optional)"));
    assert!(!fixture.path().join("state/session.enc").exists());
}

#[test]
fn backing_out_of_replacement_preserves_the_saved_login() {
    let fixture = tempfile::tempdir().unwrap();
    let state = crate::state::State::at(fixture.path().join("state")).unwrap();
    let saved = crate::vault::seal(b"original", SYNTHETIC_SESSION).unwrap();
    state.save(&saved).unwrap();
    let mut p = Pty::new("save-choice", fixture.path());
    p.until("Keep existing");
    p.type_bytes(b"y\r");
    p.until("(opt");
    p.type_bytes(b"x\r");
    p.until("local passphrase");
    p.output.clear();
    p.type_bytes(&[27]);
    p.until("(opt");
    p.output.clear();
    p.type_bytes(&[27]);
    p.until("device?");
    p.type_bytes(b"\r");
    p.finish(0);
    assert_eq!(state.read_vault().unwrap(), saved);
}

#[test]
fn empty_passphrase_needs_explicit_consent_and_then_opens_automatically() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("save-choice", fixture.path());
    p.until("device?");
    p.type_bytes(b"y\r");
    p.until("(opt");
    p.type_bytes(b"\r");
    p.until("anyway");
    assert!(!fixture.path().join("state/session.enc").exists());
    p.output.clear();
    p.type_bytes(b"\r"); // The default returns to the field.
    p.until("(opt");
    p.type_bytes(b"\ry\r");
    p.finish(0);
    let stored = std::fs::read(fixture.path().join("state/session.enc")).unwrap();
    assert!(crate::vault::opens_automatically(&stored));
    assert_eq!(
        &*crate::vault::open(b"", &stored).unwrap(),
        SYNTHETIC_SESSION
    );
}

#[test]
fn confirmation_mismatch_can_be_corrected_with_a_one_character_passphrase() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("save-choice", fixture.path());
    p.until("device?");
    p.type_bytes(b"y\r");
    p.until("(opt");
    p.type_bytes(b"x\ry\r");
    p.until("didn");
    p.type_bytes(b"x\rx\r");
    p.finish(0);
    let stored = std::fs::read(fixture.path().join("state/session.enc")).unwrap();
    assert!(!crate::vault::opens_automatically(&stored));
    assert_eq!(
        &*crate::vault::open(b"x", &stored).unwrap(),
        SYNTHETIC_SESSION
    );
}

fn count(output: &str, needle: &str) -> usize {
    output.matches(needle).count()
}

#[test]
fn quit_and_ctrl_c_keep_one_terminal_session_and_save_the_same_index() {
    for mode in ["q", "ctrlc", "preview"] {
        let fixture = tempfile::tempdir().unwrap();
        let mut p = Pty::new(mode, fixture.path());
        p.until("F2 sign");
        p.type_bytes(format!("{FIXTURE}\r").as_bytes());
        p.until(if mode == "preview" {
            "preview-fixture"
        } else {
            "fixture.txt"
        });
        p.type_bytes(match mode {
            "q" => b"q",
            "preview" => &[27],
            _ => &[3],
        });
        p.finish(0);
        let output = String::from_utf8_lossy(&p.output);
        assert!(!output.contains(FIXTURE));
        assert!(!output.contains("Cancelled"));
        assert_eq!(count(&output, "\x1b[?1049h"), 1);
        assert_eq!(count(&output, "\x1b[?1049l"), 1);
        assert!(
            count(&output, "\x1b[2J") <= 1,
            "stage changes must not clear the whole screen"
        );
        assert!(
            !output.contains("\r\x1b[2K"),
            "CLI progress must not leak into the TUI"
        );
        let key = crate::cache::key(SYNTHETIC_SESSION).unwrap();
        let (restored, format) = crate::cache::restore(
            &fixture.path().join("state/cache.enc"),
            &key,
            &AtomicBool::new(false),
        )
        .unwrap()
        .unwrap();
        let expected = match std::env::var("MEGAWREN_COMPRESS_CACHE").as_deref() {
            Ok("0") => crate::cache::Format::Original,
            _ => crate::cache::Format::Zstd,
        };
        assert_eq!(format, expected);
        assert_eq!(
            std::fs::read(restored.path().join("megaclient_statecache20_synthetic.db")).unwrap(),
            b"completed index"
        );
    }
}

#[test]
fn a_late_exit_request_preserves_the_finished_phase() {
    let app = Arc::new(Mutex::new(AppState {
        initial_preview: None,
        phase: Phase::Done,
        closing: false,
        notes: VecDeque::new(),
        revision: 0,
        state_path: String::new(),
    }));
    let shared = Arc::new(Mutex::new(Snapshot::default()));
    begin_exit(&app, &shared, &AtomicBool::new(false));
    assert!(matches!(app.lock().unwrap().phase, Phase::Done));
}

#[test]
fn hidden_input_cancellation_is_a_clean_exit_without_a_cache() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("cancel-prompt", fixture.path());
    p.until("F2 sign");
    p.type_bytes(FIXTURE.as_bytes());
    p.type_bytes(&[3]);
    p.finish(0);
    let output = String::from_utf8_lossy(&p.output);
    assert!(!output.contains(FIXTURE) && !output.contains("Cancelled"));
    assert!(!fixture.path().join("state/cache.enc").exists());
}

#[test]
fn consecutive_fields_preserve_buffered_input_without_exposing_the_secret() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("sequence", fixture.path());
    p.until("Email");
    p.type_bytes(format!("test@example.invalid\r{FIXTURE}\r").as_bytes());
    p.until("fixture.txt");
    p.type_bytes(b"q");
    p.finish(0);
    assert!(!String::from_utf8_lossy(&p.output).contains(FIXTURE));
}

#[test]
fn errors_are_shown_inside_the_same_terminal_and_not_repeated_after_exit() {
    let fixture = tempfile::tempdir().unwrap();
    let mut p = Pty::new("error", fixture.path());
    p.until("F2 sign");
    p.type_bytes(format!("{FIXTURE}\r").as_bytes());
    p.until("Could not continue");
    p.type_bytes(b"\r");
    p.finish(1);
    let output = String::from_utf8_lossy(&p.output);
    assert_eq!(count(&output, "\x1b[?1049h"), 1);
    assert_eq!(count(&output, "\x1b[?1049l"), 1);
    assert!(
        !output
            .rsplit("\x1b[?1049l")
            .next()
            .unwrap()
            .contains("Synthetic")
    );
    assert!(!output.contains(FIXTURE));
}

#[test]
fn forced_exit_during_cleanup_keeps_the_existing_snapshot() {
    let fixture = tempfile::tempdir().unwrap();
    let state = crate::state::State::at(fixture.path().join("state")).unwrap();
    let run = state.run().unwrap();
    std::fs::write(
        run.path().join("megaclient_statecache20_synthetic.db"),
        b"previous index",
    )
    .unwrap();
    let key = crate::cache::key(SYNTHETIC_SESSION).unwrap();
    crate::cache::save(
        &state.path.join("cache.enc"),
        run.path(),
        &key,
        &AtomicBool::new(false),
    )
    .unwrap();
    let previous = std::fs::read(state.path.join("cache.enc")).unwrap();
    let mut p = Pty::new("force", fixture.path());
    p.until("F2 sign");
    p.type_bytes(format!("{FIXTURE}\r").as_bytes());
    p.until("fixture.txt");
    p.type_bytes(b"q");
    let deadline = Instant::now() + Duration::from_secs(3);
    while !fixture.path().join("closing").exists() {
        assert!(Instant::now() < deadline);
        assert!(p.read_output(10), "Terminal closed before cleanup");
    }
    p.signal();
    p.finish(130);
    assert_eq!(
        std::fs::read(state.path.join("cache.enc")).unwrap(),
        previous
    );
}

#[test]
fn prompt_masks_secrets_bounds_paste_and_exposes_recovery_as_an_action() {
    let (reply, receive) = sync_channel(1);
    let mut prompt = Prompt {
        request: Request {
            label: "Unlock saved login: ".into(),
            hidden: true,
            max: 32,
            mode: InputMode::Text,
            error: None,
            reply,
        },
        value: Zeroizing::new(String::new()),
        choice: false,
        error: None,
    };
    prompt.paste(FIXTURE);
    assert!(!prompt.display_value().contains(FIXTURE));
    prompt.paste("\x1b[2J");
    assert_eq!(prompt.value.as_str(), FIXTURE);
    prompt.paste(&"x".repeat(100));
    assert_eq!(prompt.value.as_str(), FIXTURE);
    assert!(matches!(
        prompt.key(KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE)),
        Action::SignInAgain
    ));
    prompt.submit();
    assert_eq!(receive.recv().unwrap().unwrap().as_str(), FIXTURE);
}

#[test]
#[ignore = "spawned by offline lifecycle PTY tests"]
fn application_child() {
    let mode = std::env::var("MEGAWREN_UI_TEST_CASE").unwrap();
    let fixture = PathBuf::from(std::env::var_os("MEGAWREN_UI_TEST_DIR").unwrap());
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    ctrlc::set_handler(move || input::interrupt(&signal)).unwrap();
    let before = terminal_flags(0);
    let result = application_inner(cancel.clone(), |frontend| {
        let state = crate::state::State::at(fixture.join("state"))?;
        if mode == "save-choice" {
            let replacing = state.path.join("session.enc").try_exists()?;
            if let Some(pass) = crate::saved_login_passphrase(replacing, &cancel)? {
                state.save(&crate::vault::seal(pass.as_bytes(), SYNTHETIC_SESSION)?)?;
            }
            return Ok(());
        }
        if mode == "sequence" {
            let email = crate::line("Email: ", &cancel)?;
            assert_eq!(email, "test@example.invalid");
        }
        let pass = crate::prompt("Unlock saved login: ", &cancel)?;
        assert_eq!(pass.as_str(), FIXTURE);
        drop(pass);
        if mode == "error" {
            anyhow::bail!("Synthetic connection failure");
        }
        feedback::progress(Stage::LoadingCloud, 50, 100, 0, false);
        std::thread::sleep(Duration::from_millis(100));
        update(&frontend.shared, |s| {
            if mode == "preview" {
                s.preview = Some(Arc::new(PreviewState {
                    request: 1,
                    name: "preview-fixture".into(),
                    bytes: 1,
                    total: 1,
                    decoding: false,
                    error: None,
                    content: Some(Arc::new(crate::preview::Content::Text {
                        lines: vec!["preview-fixture".into()],
                        truncated: false,
                    })),
                }));
            }
            s.page = Some(Page {
                more: false,
                request: 1,
                parent: 1,
                offset: 0,
                error: None,
                entries: Arc::new(vec![Entry {
                    id: 2,
                    name: "fixture.txt".into(),
                    size: 42,
                    folder: false,
                    modified: 0,
                    shared: false,
                    exported: false,
                    parent: 0,
                    fingerprint: String::new(),
                }]),
            })
        });
        change(&frontend.app, |s| {
            if mode == "preview" {
                s.initial_preview = Some(Entry {
                    id: 2,
                    name: "preview-fixture.txt".into(),
                    size: 1,
                    folder: false,
                    modified: 0,
                    shared: false,
                    exported: false,
                    parent: 0,
                    fingerprint: String::new(),
                });
            }
            s.phase = Phase::Browser(1);
        });
        while !cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
        feedback::closing();
        feedback::progress(Stage::SavingIndex, 0, 100, 0, false);
        std::fs::write(fixture.join("closing"), b"ready")?;
        if mode == "force" {
            loop {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        std::thread::sleep(Duration::from_millis(150));
        let run = state.run()?;
        std::fs::write(
            run.path().join("megaclient_statecache20_synthetic.db"),
            b"completed index",
        )?;
        let key = crate::cache::key(SYNTHETIC_SESSION)?;
        crate::cache::save_after_interrupt(&state.path.join("cache.enc"), run.path(), &key)?;
        Err(input::Cancelled.into())
    });
    if mode == "error" {
        assert!(result.unwrap_err().is::<feedback::DisplayedError>());
    } else {
        result.unwrap();
    }
    assert_eq!(terminal_flags(0), before);
    eprintln!("Terminal restored");
    if mode == "error" {
        std::process::exit(1);
    }
}
