//! Scripted README tour. Only the account, drive contents and SDK events are simulated.
use crate::tui::*;
use ratatui::{
    Frame,
    backend::{Backend as _, TestBackend},
    buffer::Buffer,
    style::Color,
};
use serde_json::json;
use std::{
    fs,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const COLS: u16 = 112;
const ROWS: u16 = 30;
const EMAIL: &str = "robin@example.com";
const PASSWORD: &str = "demo-password";
const OTP: &str = "314159";
const MIB: i64 = 1024 * 1024;

// Encode only Ratatui's output. No PTY, environment metadata, or input events enter the cast.
struct Cast {
    file: fs::File,
    screen: Terminal<TestBackend>,
    previous: Buffer,
    caption: Option<&'static str>,
    time_ms: u32,
    home: String,
}
impl Cast {
    fn new(path: &Path) -> Result<Self> {
        crossterm::style::force_color_output(true);
        let screen = Terminal::new(TestBackend::new(COLS, ROWS))?;
        let mut file = fs::File::create(path)?;
        writeln!(
            file,
            "{}",
            json!({"version":2, "width":COLS, "height":ROWS})
        )?;
        let previous = screen.backend().buffer().clone();
        Ok(Self {
            file,
            screen,
            previous,
            caption: None,
            time_ms: 0,
            home: std::env::var("HOME")?,
        })
    }
    fn frame(
        &mut self,
        hold_ms: u32,
        caption: &'static str,
        draw: impl FnOnce(&mut Frame),
    ) -> Result<()> {
        self.screen.draw(draw)?;
        let mut buffer = self.screen.backend().buffer().clone();
        // A full block covers the whole terminal cell. Use its background fill in the cast
        // so the font's block glyph and the transfer label share the same top and bottom.
        for cell in &mut buffer.content {
            if cell.symbol() == "█" && cell.fg != Color::Reset && cell.modifier.is_empty() {
                cell.set_bg(cell.fg).set_symbol(" ");
            }
        }
        // Check full rendered cells before ANSI diffing can split paths or hidden fields.
        let visible: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        anyhow::ensure!(
            [
                self.home.as_str(),
                env!("CARGO_MANIFEST_DIR"),
                PASSWORD,
                OTP
            ]
            .iter()
            .all(|value| !visible.contains(value)),
            "A host path or an unmasked login field reached the demo"
        );
        let mut bytes = Vec::new();
        let mut output = CrosstermBackend::new(&mut bytes);
        output.draw(self.previous.diff_iter(&buffer))?;
        // A solid cursor beside a masked field looks like another character in a GIF.
        output.hide_cursor()?;
        self.previous = buffer;
        let seconds = f64::from(self.time_ms) / 1000.;
        if self.caption != Some(caption) {
            writeln!(self.file, "{}", json!([seconds, "m", caption]))?;
            self.caption = Some(caption);
        }
        writeln!(
            self.file,
            "{}",
            json!([seconds, "o", String::from_utf8(bytes)?])
        )?;
        self.time_ms += hold_ms;
        Ok(())
    }
}

fn sign_in(cast: &mut Cast) -> Result<()> {
    use lifecycle::{AppState, InputMode, Phase, preview_prompt};
    let app = AppState {
        initial_preview: None,
        phase: Phase::Input,
        closing: false,
        notes: Default::default(),
        revision: 0,
        state_path: "/demo/.megawren".into(),
    };
    for (label, value, hidden, stride, pause_ms) in [
        ("Email: ", EMAIL, false, 4, 650),
        ("Password: ", PASSWORD, true, 4, 650),
        ("Authenticator code: ", OTP, true, 1, 1600),
    ] {
        for end in (0..value.len()).step_by(stride).chain([value.len()]) {
            let prompt = preview_prompt(label, hidden, &value[..end], InputMode::Text);
            let hold = if end == value.len() {
                pause_ms
            } else if end == 0 {
                250
            } else {
                100
            };
            cast.frame(
                hold,
                "This account uses a six-digit code from an authenticator app.",
                |f| view::draw_lifecycle(f, &app, Some(&prompt), Duration::ZERO),
            )?;
        }
    }
    let masked_digits = cast
        .screen
        .backend()
        .buffer()
        .content
        .iter()
        .filter(|cell| cell.symbol() == "•")
        .count();
    assert_eq!(
        masked_digits, 6,
        "Completed authenticator field in the tour"
    );
    Ok(())
}

fn entry(id: u64, name: &str, size: i64, days_ago: i64) -> Entry {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    Entry {
        id,
        name: name.into(),
        folder: size < 0,
        size,
        modified: now - days_ago * 86400 - 3600,
        shared: false,
        exported: false,
        parent: 0,
        fingerprint: String::new(),
    }
}

fn transfer(id: u64, direction: Direction, file: &Entry, destination: &str) -> JobView {
    JobView {
        id,
        direction,
        items: vec![TransferItem::from(file)].into(),
        current_item: Some(0),
        name: file.name.clone(),
        file: file.name.clone(),
        total: file.size,
        bytes: 0,
        speed: 0.,
        done: 0,
        size: Some(file.size),
        state: JobState::Queued,
        files: 0,
        folders: 0,
        error: None,
        skipped: 0,
        skips: Vec::new(),
        present: 0,
        destination: destination.into(),
    }
}

fn advance(job: &mut JobView, elapsed_ms: u32, duration_ms: u32) {
    job.bytes = job.total * i64::from(elapsed_ms) / i64::from(duration_ms);
    job.done = job.bytes;
    if elapsed_ms == duration_ms {
        job.state = JobState::Complete;
        job.files = 1;
        job.speed = 0.;
    } else {
        job.state = JobState::Transferring;
        job.speed = job.total as f64 * 1000. / f64::from(duration_ms);
    }
}

fn picker(ui: &mut Ui) -> Option<&mut Picker> {
    match ui.modal.as_mut()? {
        Modal::Upload { picker, .. } | Modal::Download { picker, .. } => Some(picker),
        _ => None,
    }
}

fn browser(
    cast: &mut Cast,
    ui: &mut Ui,
    state: &Snapshot,
    local: &Path,
    ms: u32,
    caption: &'static str,
) -> Result<()> {
    // A real picker reads only the disposable fixture. Show its logical path during drawing,
    // then restore the real path for the next keypress and its filesystem checks.
    let real = if let Some(p) = picker(ui) {
        let logical = Path::new("/demo").join(p.directory.strip_prefix(local)?);
        Some(std::mem::replace(&mut p.directory, logical))
    } else {
        None
    };
    let result = cast.frame(ms, caption, |f| view::draw(f, ui, state));
    if let Some(real) = real {
        picker(ui).unwrap().directory = real;
    }
    result
}

#[test]
#[ignore = "renders the synthetic README tour; run scripts/demo.py"]
fn record() -> Result<()> {
    let mut cast = Cast::new(&PathBuf::from(std::env::var("MEGAWREN_DEMO_CAST")?))?;
    let scratch = tempfile::tempdir()?;
    let local = scratch.path().canonicalize()?;
    let mut ui = Ui::new(1)?;
    ui.upload_dir = local.join("Documents");
    ui.download_dir = local.join("Downloads");
    fs::create_dir(&ui.upload_dir)?;
    fs::create_dir(&ui.download_dir)?;
    let clip = entry(10, "Coast walk.mp4", 160 * MIB, 0);
    fs::File::create(ui.upload_dir.join(&clip.name))?.set_len(clip.size as u64)?;
    fs::write(ui.upload_dir.join("Packing list.md"), "# Day pack\nWater\n")?;
    fs::write(ui.upload_dir.join("Waypoints.csv"), "name,km\nHarbor,0\n")?;
    ui.loading = false;
    ui.page = Arc::new(vec![
        entry(2, "Photos", -1, 4),
        entry(3, "Dawn chorus.flac", 28 * MIB, 3),
        entry(4, "Harbor light.jpg", 6 * MIB, 1),
        entry(5, "Route maps.tar.zst", 48 * MIB, 7),
        entry(6, "Tide tables.pdf", 3 * MIB, 5),
        entry(7, "Trip notes.md", 2400, 2),
        entry(8, "Walking distances.csv", 780, 6),
    ]);
    let mut state = Snapshot {
        account: Some(crate::preview::redact_account(EMAIL)),
        connection: Connection::Ready,
        storage_pending: false,
        storage: Some(Storage {
            used: 7 * 1024 * MIB,
            total: 20 * 1024 * MIB,
        }),
        ..Default::default()
    };
    let (send, commands) = sync_channel(16);
    let press = |ui: &mut Ui, state: &Snapshot, code| {
        ui.key(
            KeyEvent::new(code, KeyModifiers::NONE),
            state,
            &send,
            &AtomicBool::new(false),
        );
    };

    sign_in(&mut cast)?;
    let mut show = |ui: &mut Ui, state: &Snapshot, ms, caption: &'static str| {
        browser(&mut cast, ui, state, &local, ms, caption)
    };
    use KeyCode::Char;
    show(
        &mut ui,
        &state,
        3300,
        "Press u to pick a file from your computer.",
    )?;
    press(&mut ui, &state, Char('u'));
    let select = "Mark the video with Space, then press u to upload it.";
    show(&mut ui, &state, 1800, select)?;
    press(&mut ui, &state, Char(' '));
    show(&mut ui, &state, 2600, select)?;
    press(&mut ui, &state, Char('u'));
    let Command::Upload {
        sources,
        parent: 1,
        destination,
    } = commands.try_recv()?
    else {
        panic!("Expected upload")
    };
    assert_eq!(sources, [ui.upload_dir.join(&clip.name)]);
    state
        .jobs
        .push_back(transfer(1, Direction::Upload, &clip, &destination));
    ui.notice = None;
    const FRAME_MS: u32 = 400;
    const UPLOAD_MS: u32 = 8000;
    let busy = "Keep browsing. The status panel shows the time left.";
    for elapsed in (0..UPLOAD_MS).step_by(FRAME_MS as usize) {
        advance(&mut state.jobs[0], elapsed, UPLOAD_MS);
        show(&mut ui, &state, FRAME_MS, busy)?;
    }
    advance(&mut state.jobs[0], UPLOAD_MS, UPLOAD_MS);
    state.storage.as_mut().unwrap().used += clip.size;
    let mut entries = ui.page.as_ref().clone();
    entries.insert(1, clip.clone());
    respond(&mut ui, &mut state, entries);
    show(&mut ui, &state, 1600, busy)?;

    // A large folder of photos, narrowed with a wildcard filter.
    let photos = photo_folder();
    press(&mut ui, &state, KeyCode::Enter);
    drain(&commands);
    respond(&mut ui, &mut state, photos.clone());
    let filter = "Press / and type to filter. * matches any text.";
    show(&mut ui, &state, 2200, filter)?;
    press(&mut ui, &state, Char('/'));
    show(&mut ui, &state, 500, filter)?;
    const PATTERN: &str = "2026*.jpg";
    for c in PATTERN.chars() {
        press(&mut ui, &state, Char(c));
        show(&mut ui, &state, 160, filter)?;
    }
    ui.filter_due = Some(Instant::now());
    ui.tick(&send);
    drain(&commands);
    let matches: Vec<Entry> = photos
        .iter()
        .filter(|e| filter::matches(PATTERN, &e.name))
        .cloned()
        .collect();
    respond(&mut ui, &mut state, matches.clone());
    show(&mut ui, &state, 2600, filter)?;
    press(&mut ui, &state, KeyCode::Enter);
    let mark = "Ctrl+A marks every match. Press d to download them.";
    show(&mut ui, &state, 1200, mark)?;
    ui.key(
        KeyEvent::new(Char('a'), KeyModifiers::CONTROL),
        &state,
        &send,
        &AtomicBool::new(false),
    );
    show(&mut ui, &state, 2600, mark)?;
    press(&mut ui, &state, Char('d'));
    press(&mut ui, &state, KeyCode::Tab);
    show(
        &mut ui,
        &state,
        3200,
        "Pick the folder for the copies, then press d again.",
    )?;
    press(&mut ui, &state, Char('d'));
    let Command::DownloadMany {
        entries,
        destination,
        overwrite: false,
    } = commands.try_recv()?
    else {
        panic!("Expected a batch download")
    };
    assert_eq!(entries.len(), matches.len());
    assert_eq!(destination, local.join("Downloads"));
    state.jobs.push_back(batch(2, &entries, "/demo/Downloads"));
    ui.notice = None;
    let downloading = "All 18 photos download as one batch.";
    const BATCH_MS: u32 = 6000;
    for elapsed in (0..BATCH_MS).step_by(FRAME_MS as usize) {
        advance_batch(&mut state.jobs[1], elapsed, BATCH_MS);
        show(&mut ui, &state, FRAME_MS, downloading)?;
    }
    advance_batch(&mut state.jobs[1], BATCH_MS, BATCH_MS);
    show(&mut ui, &state, 4000, downloading)
}

/// A folder with two years of photos and videos.
fn photo_folder() -> Vec<Entry> {
    let mut photos = Vec::new();
    let mut id = 100;
    for (year, months) in [(2025, 5..=12), (2026, 1..=6)] {
        for month in months {
            for (n, ext) in [
                (3, "jpg"),
                (8, "jpg"),
                (12, "heic"),
                (19, "jpg"),
                (24, "mov"),
            ] {
                id += 1;
                let size = if ext == "mov" {
                    180 * MIB
                } else {
                    (3 + id % 5) * MIB
                };
                photos.push(entry(
                    id as u64,
                    &format!("{year}-{month:02}-{n:02} Harbor {id:03}.{ext}"),
                    size,
                    if year == 2026 {
                        200 - i64::from(month) * 30
                    } else {
                        400
                    },
                ));
            }
        }
    }
    photos
}

/// Shows `entries` as the answer to the browser's latest listing.
fn respond(ui: &mut Ui, state: &mut Snapshot, entries: Vec<Entry>) {
    state.page = Some(Page {
        parent: ui.parent(),
        request: ui.request,
        offset: 0,
        more: false,
        error: None,
        entries: Arc::new(entries),
    });
    state.revision += 1;
    ui.apply(state);
}

fn drain(commands: &std::sync::mpsc::Receiver<Command>) {
    while commands.try_recv().is_ok() {}
}

fn batch(id: u64, entries: &[Entry], destination: &str) -> JobView {
    let mut job = transfer(id, Direction::Download, &entries[0], destination);
    job.items = entries
        .iter()
        .map(TransferItem::from)
        .collect::<Vec<_>>()
        .into();
    job.name = format!("{} (+{})", entries[0].name, entries.len() - 1);
    job.size = Some(entries.iter().map(|e| e.size).sum());
    job
}

fn advance_batch(job: &mut JobView, elapsed_ms: u32, duration_ms: u32) {
    let size = job.size.unwrap();
    job.done = size * i64::from(elapsed_ms) / i64::from(duration_ms);
    let mut before = 0;
    for (index, item) in job.items.iter().enumerate() {
        let item_size = item.size.unwrap();
        if job.done < before + item_size || index + 1 == job.items.len() {
            job.current_item = Some(index);
            job.file = item.name.clone();
            job.total = item_size;
            job.bytes = (job.done - before).min(item_size);
            job.files = index;
            break;
        }
        before += item_size;
    }
    if elapsed_ms == duration_ms {
        job.state = JobState::Complete;
        job.files = job.items.len();
        job.speed = 0.;
    } else {
        job.state = JobState::Transferring;
        job.speed = size as f64 * 1000. / f64::from(duration_ms);
    }
}
