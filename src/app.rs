//! The window: files, transport, undo, the background worker and the panels around the note editor.
use crate::audio::{Backing, Player, Voice, mix};
use crate::dsp::effects::{HARMONICS, Levels};
use crate::dsp::world::FRAME;
use crate::editor::{BgmDrag, Drag, View};
use crate::render::{Rendered, Renderer};
use crate::song::{Bgm, Contour, NAMES, Note, PitchEngine, SCALES, Song, StretchEngine, TimeMap, note_name, parse_note};
use crate::source::Source;
use crate::tape::Clip;
use crate::art::Glyph;
use crate::theme::{Theme, Tokens, bold};
use crate::wheel::Wheel;
use eframe::egui::{self, Align, Color32, DragValue, Key, Layout, Modifiers, Rect, Response, RichText, Sense, Ui, vec2};
use serde::{Deserialize, Serialize};
use std::ops::RangeInclusive;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Main,
    Pitch,
    Modulation,
    Drift,
    Vibrato,
    Transition,
    Formant,
    Level,
    Fade,
    Sibilants,
    Time,
    Handle,
    Attack,
    Cut,
}

/// Group, tool, name, key, hint.
/// Everyday tools come first; the rest do one thing each.
#[rustfmt::skip]
pub const TOOLS: [(&str, Tool, &str, Key, &str); 14] = [
    ("", Tool::Main, "Main", Key::V, "Drag up or down for pitch, sideways for time, an edge to trim or bring back audio. Double-click snaps to the key. Alt ignores the grid."),
    ("", Tool::Vibrato, "Vibrato", Key::B, "Drag across part of a note to add vibrato there; up or down sets the depth. Double-click removes it."),
    ("", Tool::Cut, "Cut", Key::C, "Click to cut a note in two. Double-click a seam to join the two notes again."),
    ("Pitch", Tool::Pitch, "Centre", Key::P, "Drag up or down to move the pitch, without moving time. Alt ignores the key, Shift is fine. Double-click snaps to the key."),
    ("", Tool::Modulation, "Modulation", Key::M, "How much the pitch wobbles: drag down for a flatter note, up for more of the sung vibrato. Double-click resets."),
    ("", Tool::Drift, "Drift", Key::D, "How much the pitch slowly slides off: drag down to hold it steady. Double-click resets."),
    ("", Tool::Transition, "Transition", Key::T, "Drag sideways near the seam of two notes to set how long the glide between them takes. Double-click resets."),
    ("Sound", Tool::Formant, "Formant", Key::F, "Drag up for a smaller, brighter voice, down for a bigger, darker one. The pitch stays. Double-click resets."),
    ("", Tool::Level, "Level", Key::A, "Drag up or down to change the volume. Double-click mutes or unmutes."),
    ("", Tool::Fade, "Fade", Key::E, "Drag the left half of a note for a fade in, the right half for a fade out. Double-click removes both."),
    ("", Tool::Sibilants, "Sibilants", Key::S, "Drag up or down to change the volume of s, sh and t sounds only. Double-click resets."),
    ("Time", Tool::Time, "Move", Key::Y, "Drag a note sideways to move it, an edge to stretch it slower or faster. Joined notes follow. Alt ignores the grid."),
    ("", Tool::Handle, "Handles", Key::H, "Drag inside a note to pull that moment earlier or later without moving the note. Double-click removes a handle."),
    ("", Tool::Attack, "Attack", Key::K, "Drag up for a faster attack, down for a slower one. Double-click resets."),
];

/// How hard Enforce pulls: name, then onto the note, drift removed and wobble removed (percent), hint.
const STYLES: [(&str, [f64; 3], &str); 3] = [
    ("Natural", [80.0, 0.0, 0.0], "Closer to the note, with every bend and wobble left in."),
    ("Tight", [100.0, 60.0, 30.0], "Right on the note and steady, still a voice."),
    ("Hard", [100.0, 100.0, 100.0], "Locked flat to the note, the robotic sound."),
];

/// The three steps, on the first screen and in the help.
const START: [(&str, &str); 3] = [
    ("Pick the key", "Choose it on the right, or let Find key guess it from the singing."),
    ("Enforce", "Press the blue button. Every note is pulled onto the key."),
    ("Fix by hand", "Drag a note, or select it and click a key on the keyboard to force it there."),
];

/// The edits people look for first, and the tool each one needs.
const EDITS: [(&str, Tool, &str); 4] = [
    ("Trim", Tool::Main, "Drag the left or right edge of a note. It stops at the next note, or where the recording ends."),
    ("Move", Tool::Main, "Drag the middle of a note sideways."),
    ("Stretch", Tool::Time, "Drag the left or right edge of a note to make it longer or shorter."),
    ("Cut", Tool::Cut, "Click a note to cut it in two. Double-click the seam to join it again."),
];

const SHORTCUTS: [(&str, &str); 21] = [
    ("Space", "Play or stop"),
    ("L", "Loop the selection"),
    ("O", "Hear the original"),
    ("Home", "Back to the start"),
    ("Arrows", "Move notes; Shift is fine"),
    (", and .", "Previous and next note"),
    ("X", "Mute or unmute"),
    ("Delete", "Delete the notes"),
    ("Ctrl+X, C, V", "Cut, copy, paste at playhead"),
    ("Z", "Zoom to the selection"),
    ("Ctrl+wheel", "Zoom time"),
    ("Alt+wheel", "Zoom pitch"),
    ("Middle drag", "Move the view"),
    ("Hold right-click", "Tool wheel"),
    ("Alt+drag", "Ignore the grid and the key"),
    ("Ctrl+A", "Select every note"),
    ("Esc", "Select nothing"),
    ("Ctrl+Z, Ctrl+Y", "Undo, redo"),
    ("Ctrl+S", "Save the project"),
    ("Ctrl+E", "Export a WAV"),
    ("F1", "This help"),
];

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    theme: Theme,
    zoom: f32,
    /// Sections of the panel that are open.
    sections: Vec<String>,
    /// The controls under the selected notes.
    quick: bool,
    /// Last opened files, newest first.
    recent: Vec<PathBuf>,
    /// Onto the note, drift removed and wobble removed, in percent.
    enforce: [f64; 3],
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: Theme::Dark,
            zoom: 1.0,
            sections: vec!["Pitch".into(), "Sound".into()],
            quick: true,
            recent: vec![],
            enforce: STYLES[1].1,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Project {
    version: u32,
    audio: PathBuf,
    song: Song,
}

enum Job {
    /// A recording, or a project that points to one.
    Open(PathBuf),
    Render(Arc<Source>, Song, u64, Option<Arc<Backing>>),
    Bgm(PathBuf),
}

struct Opened {
    src: Arc<Source>,
    audio: PathBuf,
    /// Set when it came from a project file.
    project: Option<(PathBuf, Song)>,
}

enum Done {
    Open(Result<Opened, String>),
    Render(Result<Rendered, String>, u64),
    Bgm(PathBuf, Result<Arc<Backing>, String>),
}

/// What to do once unsaved changes are dealt with.
#[derive(Clone)]
enum Next {
    Quit,
    Open(PathBuf),
}

/// One frame of the edited pitch in played time.
pub struct CurvePoint {
    pub edited: f32,
    pub sung: f32,
    pub voiced: bool,
}

pub struct App {
    /// The vocal track as cut and pasted; this is what the notes and engines work on.
    pub src: Option<Arc<Source>>,
    /// The file as loaded, and the track `src` was built from.
    recording: Option<Arc<Source>>,
    built: Vec<crate::tape::Piece>,
    clipboard: Clip,
    /// The decoded backing track and the file it came from.
    pub backing: Option<(PathBuf, Arc<Backing>)>,
    /// Backing track being read, one picked to be added, and one that could not be read.
    loading: Option<PathBuf>,
    adding: Option<PathBuf>,
    unreadable: Option<PathBuf>,
    pub bgm_drag: Option<BgmDrag>,
    audio: PathBuf,
    project: Option<PathBuf>,
    pub song: Song,
    /// The last state that was recorded for undo and sent to the renderer.
    base: Song,
    saved: Song,
    undo: Vec<Song>,
    redo: Vec<Song>,
    /// Selected notes, rising.
    pub sel: Vec<usize>,
    pub tool: Tool,
    pub view: View,
    pub drag: Option<Drag>,
    pub wheel: Option<Wheel>,
    pub snap_time: bool,
    pub snap_pitch: bool,
    pub map: TimeMap,
    /// Every FRAME of played time.
    pub curve: Vec<CurvePoint>,
    drawn: Option<Song>,
    pub hint: String,
    message: Option<(String, bool)>,
    prefs: Prefs,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    opening: bool,
    /// Number of the latest render asked for, and of the one on hand.
    asked: u64,
    pub got: u64,
    pub rendered: Option<Arc<Rendered>>,
    export: Option<PathBuf>,
    player: Option<Player>,
    /// The note that sounds because the mouse holds it.
    pub held: Option<usize>,
    /// Never opens the audio device by editing; for tests.
    pub silent: bool,
    pub cursor: f64,
    looping: bool,
    original: bool,
    next: Option<Next>,
    quitting: bool,
    pub limiter_open: bool,
    /// Limiter view of one note: (render number, note, levels).
    pub levels: Option<(u64, usize, Levels)>,
    quantise: f64,
    help: bool,
    /// Harmonic that the limiter's number fields edit.
    pub harmonic: usize,
    title: String,
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> App {
        crate::theme::install_font(&cc.egui_ctx);
        let prefs: Prefs = cc.storage.and_then(|s| eframe::get_value(s, "prefs")).unwrap_or_default();
        prefs.theme.apply(&cc.egui_ctx);
        cc.egui_ctx.set_zoom_factor(prefs.zoom.clamp(0.8, 2.0));
        let (jobs, inbox) = channel();
        let (outbox, done) = channel();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || worker(inbox, outbox, ctx));
        let song = Song::new(vec![]);
        App {
            src: None,
            recording: None,
            built: vec![],
            clipboard: vec![],
            backing: None,
            loading: None,
            adding: None,
            unreadable: None,
            bgm_drag: None,
            audio: PathBuf::new(),
            project: None,
            base: song.clone(),
            saved: song.clone(),
            song,
            undo: vec![],
            redo: vec![],
            sel: vec![],
            tool: Tool::Main,
            view: View::default(),
            drag: None,
            wheel: None,
            snap_time: true,
            snap_pitch: true,
            map: TimeMap::new(&[], 1.0),
            curve: vec![],
            drawn: None,
            hint: String::new(),
            message: None,
            prefs,
            jobs,
            done,
            opening: false,
            asked: 0,
            got: 0,
            rendered: None,
            export: None,
            player: None,
            held: None,
            silent: false,
            cursor: 0.0,
            looping: false,
            original: false,
            next: None,
            quitting: false,
            limiter_open: false,
            levels: None,
            quantise: 100.0,
            help: false,
            harmonic: 0,
            title: String::new(),
        }
    }

    pub fn theme(&self) -> &'static Tokens {
        self.prefs.theme.tokens()
    }

    pub fn set_theme(&mut self, ctx: &egui::Context, theme: Theme) {
        self.prefs.theme = theme;
        theme.apply(ctx);
    }

    pub fn quick(&self) -> bool {
        self.prefs.quick
    }

    /// The selected notes, or all of them if none is selected.
    pub fn targets(&self) -> Vec<usize> {
        if self.sel.is_empty() { (0..self.song.notes.len()).collect() } else { self.sel.clone() }
    }

    pub fn rendering(&self) -> bool {
        self.got != self.asked || self.opening
    }

    // ---------------------------------------------------------------- files

    pub fn open(&mut self, path: PathBuf) {
        if self.song != self.saved {
            self.next = Some(Next::Open(path));
        } else {
            self.open_now(path);
        }
    }

    fn open_now(&mut self, path: PathBuf) {
        self.opening = true;
        self.message = None;
        self.jobs.send(Job::Open(path)).expect("the worker runs as long as the window");
    }

    fn opened(&mut self, o: Opened) {
        if let Some(p) = &self.player {
            p.play(false);
        }
        self.player = None; // the next recording may have another sample rate
        let opened = o.project.as_ref().map_or(&o.audio, |p| &p.0).clone();
        self.prefs.recent.retain(|p| *p != opened);
        self.prefs.recent.insert(0, opened);
        self.prefs.recent.truncate(5);
        let notes = o.src.notes.clone();
        let found = notes.iter().filter(|n| n.pitched).count();
        let (project, song) = match o.project {
            Some((path, song)) => (Some(path), song),
            None => {
                let keep = Song { notes, tape: vec![], ..self.song.clone() }; // tempo, key, engines and backing track carry over
                (None, keep)
            }
        };
        (self.audio, self.project) = (o.audio, project);
        (self.base, self.saved, self.song) = (song.clone(), song.clone(), song);
        (self.undo, self.redo, self.sel) = (vec![], vec![], vec![]);
        (self.drag, self.rendered, self.levels, self.drawn, self.export) = (None, None, None, None, None);
        self.cursor = 0.0;
        self.view = View::default();
        (self.recording, self.src, self.built) = (Some(o.src.clone()), Some(o.src), vec![]);
        (self.clipboard, self.unreadable, self.adding, self.bgm_drag) = (vec![], None, None, None);
        if found == 0 {
            self.message = Some(("No pitched notes found in this recording. Effects and timing still work on what was found.".into(), false));
        }
        self.submit();
    }

    fn submit(&mut self) {
        self.sync_tape();
        if let Some(src) = self.src.clone() {
            self.asked += 1;
            let backing = self.heard_backing().map(|b| b.1.clone());
            self.send(Job::Render(src, self.song.clone(), self.asked, backing));
        }
    }

    fn send(&self, job: Job) {
        self.jobs.send(job).expect("the worker runs as long as the window");
    }

    /// The loaded backing track, if the song has it and it is not muted.
    fn heard_backing(&self) -> Option<&(PathBuf, Arc<Backing>)> {
        let want = self.song.bgm.as_ref().filter(|b| !b.mute)?;
        self.backing.as_ref().filter(|b| b.0 == want.path)
    }

    /// Rebuilds the track after it was cut or pasted, or an undo changed it back.
    fn sync_tape(&mut self) {
        let Some(recording) = &self.recording else { return };
        if self.built == self.song.tape {
            return;
        }
        let track = || Arc::new(recording.assemble(&self.song.tape, &self.song.notes));
        self.src = Some(if self.song.tape.is_empty() { recording.clone() } else { track() });
        self.built = self.song.tape.clone();
        (self.drawn, self.levels) = (None, None);
    }

    /// Reads the backing track the song names, if it is not in memory yet.
    fn sync_bgm(&mut self) {
        let Some(want) = self.song.bgm.as_ref().map(|b| b.path.clone()) else { return };
        let loaded = self.backing.as_ref().is_some_and(|b| b.0 == want);
        if !loaded && self.loading.is_none() && self.unreadable.as_ref() != Some(&want) {
            self.loading = Some(want.clone());
            self.send(Job::Bgm(want));
        }
    }

    /// Puts this file under the vocal once it has been read.
    pub fn add_bgm(&mut self, path: PathBuf) {
        (self.adding, self.loading, self.unreadable) = (Some(path.clone()), Some(path.clone()), None);
        self.send(Job::Bgm(path));
    }

    pub fn ask_bgm(&mut self) {
        let dialog = rfd::FileDialog::new().add_filter("Audio", &["wav", "flac", "mp3", "ogg", "m4a", "aif", "aiff"]);
        if let Some(p) = dialog.pick_file() {
            self.add_bgm(p);
        }
    }

    /// Lays the grid over the backing track: its tempo, and bar 1 on its first beat.
    pub fn fit_grid(&mut self) {
        let Some(bgm) = &self.song.bgm else { return };
        let tempo = self.backing.as_ref().filter(|b| b.0 == bgm.path).and_then(|b| b.1.tempo);
        let Some((bpm, first)) = tempo else {
            self.message = Some(("No steady beat found in the backing track. Set the BPM and \"Bar 1 at\" by hand.".into(), false));
            return;
        };
        let mut at = bgm.start + first;
        if !(-60.0..=600.0).contains(&at) {
            at = at.rem_euclid(60.0 / bpm * self.song.beats_per_bar as f64);
        }
        (self.song.bpm, self.song.grid_start) = (bpm, at);
        self.message = Some((format!("The grid now follows the backing track: {bpm} BPM. Ctrl+Z takes it back."), false));
    }

    pub fn loading_bgm(&self) -> bool {
        self.loading.is_some()
    }

    fn bgm_loaded(&mut self, path: PathBuf, result: Result<Arc<Backing>, String>) {
        if self.loading.as_ref() == Some(&path) {
            self.loading = None;
        }
        let added = self.adding.as_ref() == Some(&path);
        if added {
            self.adding = None;
        }
        match result {
            Ok(b) => {
                if added {
                    let trim = (0.0, b.duration());
                    self.song.bgm = Some(Bgm { path: path.clone(), start: 0.0, trim, gain_db: 0.0, mute: false });
                }
                self.backing = Some((path, b));
                if added {
                    self.fit_grid();
                } else {
                    self.submit();
                }
            }
            Err(e) => {
                if !added {
                    self.unreadable = Some(path.clone());
                }
                self.message = Some((format!("Backing track {}: {e}", path.display()), true));
            }
        }
    }

    fn save(&mut self, ask: bool) -> bool {
        let path = match &self.project {
            Some(p) if !ask => p.clone(),
            _ => {
                let name = format!("{}.freq", self.audio.file_stem().unwrap_or_default().to_string_lossy());
                match rfd::FileDialog::new().add_filter("FreqEnforcer project", &["freq"]).set_file_name(name).save_file() {
                    Some(p) => p,
                    None => return false,
                }
            }
        };
        // an older FreqEnforcer would drop the cuts and the backing track, so it must not open such a project
        let version = if self.song.tape.is_empty() && self.song.bgm.is_none() { 1 } else { 2 };
        let project = Project { version, audio: self.audio.clone(), song: self.song.clone() };
        // write beside the file first, so a failed save cannot damage the old one
        let temp = path.with_extension("freq.part");
        let text = serde_json::to_string(&project).expect("a song has nothing JSON cannot hold");
        match std::fs::write(&temp, text).and_then(|_| std::fs::rename(&temp, &path)) {
            Ok(()) => {
                self.message = Some((format!("Saved {}", path.display()), false));
                self.saved = self.song.clone();
                self.project = Some(path);
                true
            }
            Err(e) => {
                self.message = Some((format!("The project was not saved: {e}"), true));
                false
            }
        }
    }

    fn ask_export(&mut self) {
        if self.rendered.is_none() && self.got == self.asked {
            self.message = Some(("There is nothing to export: the last edit could not be rendered. Undo it first.".into(), true));
            return;
        }
        let kind = if self.song.bgm.as_ref().is_some_and(|b| !b.mute) { "mix" } else { "edited" };
        let name = format!("{} ({kind}).wav", self.audio.file_stem().unwrap_or_default().to_string_lossy());
        self.export = rfd::FileDialog::new().add_filter("WAV", &["wav"]).set_file_name(name).save_file();
    }

    /// Writes the export once the render on hand is the latest one.
    fn export_when_ready(&mut self) {
        let bgm = self.song.bgm.as_ref().filter(|b| !b.mute);
        if self.got != self.asked || (bgm.is_some() && self.loading.is_some()) {
            return;
        }
        let (Some(r), Some(src)) = (&self.rendered, &self.src) else { return };
        let Some(path) = self.export.take() else { return };
        self.message = Some(if path == self.audio || bgm.is_some_and(|b| b.path == path) {
            ("Pick another name: this would overwrite a file you are working from.".into(), true)
        } else if bgm.is_some() && r.mix.is_none() {
            ("The backing track is not loaded. Mute or remove it to export the vocal alone.".into(), true)
        } else {
            let (x, channels, sr, peak) = match &r.mix {
                Some(m) if bgm.is_some() => (&m.x[..], 2, m.sr, m.peak),
                _ => (&r.audio[..], 1, src.sr, r.peak),
            };
            match write_wav(&path, x, channels, sr, peak) {
                Ok(true) => (format!("Exported {}, turned down to fit (peak was {:.1} dB over)", path.display(), 20.0 * peak.log10()), false),
                Ok(false) => (format!("Exported {}", path.display()), false),
                Err(e) => (format!("The export failed: {e}"), true),
            }
        });
    }

    // ---------------------------------------------------------------- playback

    fn player(&mut self) -> Option<&Player> {
        if self.player.as_ref().is_some_and(|p| p.failed()) {
            self.player = None;
            self.message = Some(("The audio device was disconnected. Press play to use the current one.".into(), true));
            return None;
        }
        if self.player.is_none() {
            self.src.as_ref()?;
            match Player::new(self.rate()) {
                Ok(p) => self.player = Some(p),
                Err(e) => self.message = Some((e, true)),
            }
            self.feed();
        }
        self.player.as_ref()
    }

    /// The rate of what would play now.
    fn rate(&self) -> u32 {
        let mixed = self.rendered.as_ref().filter(|_| !self.original).and_then(|r| r.mix.as_ref());
        mixed.map_or_else(|| self.src.as_ref().map_or(44100, |s| s.sr), |m| m.sr)
    }

    /// Hands the current audio to the player.
    fn feed(&mut self) {
        // the backing track may run at another rate than the vocal, which takes a new stream
        let rate = self.rate();
        if let Some(p) = self.player.as_ref().filter(|p| p.sr != rate) {
            let (at, on) = (p.pos(), p.playing());
            self.player = None;
            match Player::new(rate) {
                Ok(p) => {
                    p.seek(at);
                    p.play(on);
                    self.player = Some(p);
                    self.set_range();
                }
                Err(e) => self.message = Some((e, true)),
            }
        }
        if let (Some(p), Some(src)) = (&self.player, &self.src) {
            // shortcut: the player holds its own copy of the vocal, share the buffer if memory gets tight
            match &self.rendered {
                Some(r) if !self.original => match &r.mix {
                    Some(m) => p.set_buffer(m.x.clone(), 2),
                    None => p.set_buffer(Arc::new(r.audio.clone()), 1),
                },
                _ => p.set_buffer(Arc::new(src.x.clone()), 1),
            }
        }
    }

    /// The original plays in recorded time, the edit in played time; the playhead stays on the same syllable.
    fn toggle_original(&mut self) {
        let at = self.playhead();
        self.original = !self.original;
        self.feed();
        self.seek(at);
    }

    fn toggle_play(&mut self) {
        if self.playing() {
            self.player.iter().for_each(|p| p.play(false));
            return;
        }
        let (at, range) = (self.cursor, self.loop_range());
        if self.player().is_some() {
            self.seek(range.map_or(at, |r| if at >= r.0 && at < r.1 { at } else { r.0 }));
            self.set_range();
            self.player.iter().for_each(|p| p.play(true));
        }
    }

    /// Sounds note `i` up to the grabbed time `t` and holds it there, until `release`.
    pub fn hold(&mut self, i: usize, t: f64) {
        let Some(src) = self.src.clone() else { return };
        let n = &self.song.notes[i];
        if !n.pitched || n.mute || self.playing() {
            return;
        }
        let pitch = n.pitch;
        let bend = |t: f64| self.curve.get((t / FRAME) as usize).map_or(0.0, |c| c.edited as f64 - pitch);
        let Some(voice) = Voice::new(&src, &self.map, n, t, bend) else { return };
        self.held = Some(i);
        if !self.silent
            && let Some(p) = self.player()
        {
            p.hold(voice, pitch);
        }
    }

    /// Moves the held note to where the drag has it.
    pub fn bend_held(&self) {
        if let (Some(n), Some(p)) = (self.held.and_then(|i| self.song.notes.get(i)), &self.player) {
            p.bend_to(n.pitch);
        }
    }

    pub fn release(&mut self) {
        self.held = None;
        self.player.iter().for_each(|p| p.release());
    }

    fn set_range(&self) {
        // the original has no backing track, so it ends with the vocal
        let vocal = |t: f64| self.map.src(t.min(self.map.end()));
        let range = self.loop_range().map(|r| if self.original { (vocal(r.0), vocal(r.1)) } else { r });
        self.player.iter().for_each(|p| p.set_range(range));
    }

    pub fn loop_range(&self) -> Option<(f64, f64)> {
        if !self.looping {
            return None;
        }
        match (self.sel.first(), self.sel.last()) {
            (Some(&a), Some(&b)) => Some((self.song.notes[a].out.0, self.song.notes[b].out.1)),
            _ => Some((0.0, self.end())),
        }
    }

    /// When the vocal and the backing track are both over.
    pub fn end(&self) -> f64 {
        self.map.end().max(self.song.bgm.as_ref().map_or(0.0, |b| b.end()))
    }

    pub fn seek(&mut self, t: f64) {
        self.cursor = t.clamp(0.0, self.end());
        if let Some(p) = &self.player {
            p.seek(if self.original { self.map.src(self.cursor) } else { self.cursor });
        }
    }

    pub fn playing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.playing())
    }

    /// Where the playhead is drawn.
    pub fn playhead(&self) -> f64 {
        self.player.as_ref().filter(|p| p.playing()).map_or(self.cursor, |p| if self.original { self.map.out(p.pos()) } else { p.pos() })
    }

    // ---------------------------------------------------------------- edits

    fn step_history(&mut self, back: bool) {
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(s) = from.pop() {
            to.push(std::mem::replace(&mut self.song, s));
            self.base = self.song.clone();
            self.sel.retain(|&i| i < self.song.notes.len());
            self.submit();
        }
    }

    /// Records the edit once the mouse button is up, so a whole drag is one undo step.
    fn commit(&mut self, ctx: &egui::Context) {
        self.song.carry_tails();
        self.sync_bgm();
        if self.drag.is_none() && !ctx.input(|i| i.pointer.any_down()) && self.song != self.base {
            self.undo.push(std::mem::replace(&mut self.base, self.song.clone()));
            self.redo.clear();
            self.submit();
        }
    }

    /// Length of the recording itself.
    pub fn recorded(&self) -> f64 {
        self.recording.as_ref().map_or(0.0, |s| s.duration())
    }

    pub fn delete(&mut self) {
        let sel = std::mem::take(&mut self.sel);
        self.song.delete(self.recorded(), &sel);
    }

    pub fn copy(&mut self, ctx: &egui::Context) {
        if self.sel.is_empty() {
            return;
        }
        self.clipboard = self.song.copy(self.recorded(), &self.sel);
        // the system clipboard has to hold some text, or Ctrl+V never reaches the window
        ctx.copy_text(format!("{} from FreqEnforcer", self.who()));
        self.message = Some((format!("Copied {}. Ctrl+V pastes at the playhead.", self.who()), false));
    }

    pub fn can_paste(&self) -> bool {
        !self.clipboard.is_empty()
    }

    /// Pastes at the playhead, over whatever is there, and leaves the playhead after it for the next one.
    pub fn paste(&mut self) {
        let Some(width) = self.clipboard.last().map(|c| c.0.out.1) else { return };
        let now = self.playhead();
        let mut at = now;
        if self.snap_time {
            // on the grid, without eating into the note that ends at the playhead
            at = self.song.snap_time(now);
            if at < now && self.song.notes.iter().any(|n| n.out.1 > at + 1e-6 && n.out.1 <= now + 1e-6) {
                at += self.song.grid * self.song.beat();
            }
        }
        let at = at.max(0.0);
        self.sync_tape();
        let Some(src) = self.src.clone() else { return };
        self.sel = self.song.paste(&src, self.recorded(), at, &self.clipboard);
        self.refresh_curve();
        if !self.playing() {
            self.seek(at + width);
        }
    }

    /// Moves notes in time. The whole vocal moves as one, however far.
    pub fn move_notes(&mut self, sel: &[usize], dt: f64) {
        if !sel.is_empty() && sel.len() == self.song.notes.len() {
            self.song.slide(self.recorded(), dt);
        } else {
            self.song.move_time(sel, dt);
        }
    }

    pub fn cut(&mut self, i: usize, t: f64) {
        self.sync_tape();
        if let Some(src) = self.src.clone()
            && self.song.split(&src, i, t)
        {
            self.sel = vec![i + 1];
        }
    }

    pub fn join(&mut self, i: usize) {
        self.sync_tape();
        if let Some(src) = self.src.clone()
            && self.song.merge(&src, i)
        {
            self.sel = vec![i];
        }
    }

    pub fn nudge_pitch(&mut self, by: f64) {
        for i in self.sel.clone() {
            let p = self.song.notes[i].pitch;
            let mut to = p + by;
            if self.snap_pitch && by.abs() >= 1.0 {
                let step = by.signum();
                to = (p + step * 0.5 + step * 0.01).round();
                while !self.song.in_scale(to as i64) {
                    to += step;
                }
            }
            self.song.notes[i].pitch = to.clamp(0.0, 127.0);
        }
    }

    fn refresh_curve(&mut self) {
        self.sync_tape();
        let Some(src) = self.src.clone() else { return };
        if self.drawn.as_ref() == Some(&self.song) {
            return;
        }
        self.map = TimeMap::new(&self.song.notes, src.duration());
        let contour = Contour::new(&src, &self.song.notes);
        self.curve = (0..(self.map.end() / FRAME) as usize)
            .map(|i| {
                let t = i as f64 * FRAME;
                let s = self.map.src(t);
                CurvePoint { edited: contour.midi(t, s) as f32, sung: src.midi_at(s) as f32, voiced: src.melodic_at(s) }
            })
            .collect();
        self.drawn = Some(self.song.clone());
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() || self.next.is_some() || egui::Popup::is_any_open(ctx) {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::F1)) {
            self.help = !self.help;
        }
        if self.help {
            return;
        }
        let hit = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let (none, ctrl, shift) = (Modifiers::NONE, Modifiers::COMMAND, Modifiers::SHIFT);
        if hit(ctrl, Key::O) {
            self.ask_open();
        }
        if self.src.is_none() {
            return;
        }
        if hit(ctrl | shift, Key::S) {
            self.save(true);
        }
        if hit(ctrl, Key::S) {
            self.save(false);
        }
        if hit(ctrl, Key::E) {
            self.ask_export();
        }
        if hit(ctrl | shift, Key::Z) || hit(ctrl, Key::Y) {
            self.step_history(false);
        }
        if hit(ctrl, Key::Z) {
            self.step_history(true);
        }
        if hit(ctrl, Key::A) {
            self.sel = (0..self.song.notes.len()).collect();
        }
        if hit(none, Key::Space) {
            self.toggle_play();
        }
        if hit(none, Key::Escape) {
            self.sel.clear();
        }
        if hit(none, Key::Home) {
            self.seek(0.0);
            self.view.x0 = 0.0;
        }
        if hit(none, Key::Z) {
            self.view.fit = true;
        }
        if hit(none, Key::O) {
            self.toggle_original();
        }
        if hit(none, Key::L) {
            self.looping = !self.looping;
        }
        for (_, tool, _, key, _) in TOOLS {
            if hit(none, key) {
                self.tool = tool;
            }
        }
        for (key, up) in [(Key::ArrowUp, 1.0), (Key::ArrowDown, -1.0)] {
            if hit(shift, key) {
                self.nudge_pitch(0.1 * up);
            }
            if hit(none, key) {
                self.nudge_pitch(up);
            }
        }
        for (key, dir) in [(Key::ArrowRight, 1.0), (Key::ArrowLeft, -1.0)] {
            if hit(shift, key) {
                self.move_notes(&self.sel.clone(), 0.01 * dir);
            }
            if hit(none, key) {
                self.move_notes(&self.sel.clone(), dir * self.song.grid * self.song.beat());
            }
        }
        if hit(none, Key::X) {
            self.toggle_mute();
        }
        if hit(none, Key::Delete) || hit(none, Key::Backspace) {
            self.delete();
        }
        // egui turns Ctrl+C, X and V into events of their own
        let (copy, cut, paste) = ctx.input(|i| {
            let has = |f: fn(&egui::Event) -> bool| i.events.iter().any(f);
            (has(|e| *e == egui::Event::Copy), has(|e| *e == egui::Event::Cut), has(|e| matches!(e, egui::Event::Paste(_))))
        });
        if copy || cut {
            self.copy(ctx);
        }
        if cut {
            self.delete();
        }
        if paste {
            self.paste();
        }
        for (key, dir) in [(Key::Period, 1), (Key::Comma, -1)] {
            if hit(none, key) && !self.song.notes.is_empty() {
                let last = self.song.notes.len() as i64 - 1;
                let at = self.sel.last().map_or(0, |&i| (i as i64 + dir).clamp(0, last));
                self.sel = vec![at as usize];
            }
        }
    }

    fn toggle_mute(&mut self) {
        let on = self.sel.iter().any(|&i| !self.song.notes[i].mute);
        self.sel.iter().for_each(|&i| self.song.notes[i].mute = on);
    }

    fn ask_open(&mut self) {
        let dialog = rfd::FileDialog::new().add_filter("Audio and projects", &["wav", "flac", "mp3", "ogg", "m4a", "aif", "aiff", "freq"]);
        if let Some(p) = dialog.pick_file() {
            self.open(p);
        }
    }

    // ---------------------------------------------------------------- panels

    /// Shows `text` in the hint bar while the pointer is over the control.
    fn hinted(&mut self, r: Response, text: &str) -> Response {
        if r.hovered() || r.has_focus() {
            self.hint = text.into();
        }
        r
    }

    fn button(&mut self, ui: &mut Ui, on: bool, label: &str, hint: &str) -> bool {
        let t = self.theme();
        let text = RichText::new(label).color(if on { t.accent } else if ui.is_enabled() { t.fg1 } else { t.fg_off });
        let r = ui.add(egui::Button::new(text).fill(t.bg2));
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, label));
        if on {
            // not by colour alone
            ui.painter().hline(r.rect.x_range().shrink(4.0), r.rect.bottom() - 2.0, (2.0, t.accent));
        }
        self.hinted(r, hint).clicked()
    }

    /// The one big button: the thing this program is for.
    fn hero(&mut self, ui: &mut Ui, label: &str, size: egui::Vec2, hint: &str) -> bool {
        let t = self.theme();
        let text = RichText::new(label).font(bold(14.0)).color(t.accent_fg);
        let text = egui::Button::new(text).fill(t.accent).stroke((1.0, t.accent)).corner_radius(4);
        let r = ui.add_sized(size, text);
        self.hinted(r, hint).clicked()
    }

    fn glyph_button(&mut self, ui: &mut Ui, on: bool, glyph: Glyph, label: &str, hint: &str) -> bool {
        let t = self.theme();
        let (rect, r) = ui.allocate_exact_size(vec2(28.0, 24.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, label));
        if r.hovered() {
            ui.painter().rect_filled(rect, 2.0, t.bg3);
        }
        if r.has_focus() {
            ui.painter().rect_stroke(rect, 2.0, (1.0, t.accent), egui::StrokeKind::Inside);
        }
        let color = if !ui.is_enabled() { t.fg_off } else if on { t.accent } else { t.fg1 };
        crate::art::glyph(ui.painter(), rect.center(), glyph, color);
        if on {
            ui.painter().hline(rect.x_range().shrink(4.0), rect.bottom() - 1.0, (2.0, t.accent));
        }
        self.hinted(r, hint).clicked()
    }

    /// Our own window frame: menus, transport, window buttons. Empty parts of it move the window.
    fn title_bar(&mut self, ui: &mut Ui) {
        let t = self.theme();
        let ctx = ui.ctx().clone();
        let full = ui.max_rect();
        let maximised = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let grip = ui.interact(full, ui.scope_id().with("grip"), Sense::CLICK | Sense::DRAG);
        if grip.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if grip.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximised));
        }

        let part = |rect: Rect, layout: Layout| egui::UiBuilder::new().max_rect(rect).layout(layout);
        let left = ui.scope_builder(part(full.with_min_x(full.left() + 8.0), Layout::left_to_right(Align::Center)), |ui| {
            let (mark, _) = ui.allocate_exact_size(vec2(26.0, 24.0), Sense::hover());
            crate::art::mark(ui.painter(), mark, t);
            ui.add_space(4.0);
            self.menus(ui)
        });

        let mut buttons = full.left_top();
        for (k, (glyph, label)) in [
            (Glyph::Close, "Close window"),
            (if maximised { Glyph::Restore } else { Glyph::Maximise }, if maximised { "Restore window" } else { "Maximise window" }),
            (Glyph::Minimise, "Minimise window"),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = Rect::from_min_size(egui::pos2(full.right() - 46.0 * (k + 1) as f32, full.top()), vec2(46.0, full.height()));
            buttons = rect.left_top();
            let r = ui.interact(rect, ui.scope_id().with(label), Sense::click());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
            let close = glyph == Glyph::Close;
            if r.hovered() || r.has_focus() {
                ui.painter().rect_filled(rect, 0.0, if close { t.err } else { t.bg3 });
            }
            crate::art::glyph(ui.painter(), rect.center(), glyph, if close && (r.hovered() || r.has_focus()) { t.bg1 } else { t.fg1 });
            if self.hinted(r, label).clicked() {
                match glyph {
                    Glyph::Close => close_window(&ctx),
                    Glyph::Minimise => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
                    _ => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximised)),
                }
            }
        }

        const TRANSPORT: f32 = 372.0;
        let x = (full.center().x - TRANSPORT / 2.0).max(left.inner + 8.0);
        let middle = Rect::from_x_y_ranges(x..=x + TRANSPORT, full.y_range());
        let ready = self.src.is_some();
        ui.scope_builder(part(middle, Layout::left_to_right(Align::Center)), |ui| {
            ui.add_enabled_ui(ready, |ui| self.transport(ui));
        });

        let right = Rect::from_x_y_ranges(middle.right() + 8.0..=buttons.x - 8.0, full.y_range());
        ui.scope_builder(part(right, Layout::right_to_left(Align::Center)), |ui| {
            ui.add_enabled_ui(ready, |ui| {
                if self.button(ui, false, "Export", "Write what you hear as a 24-bit WAV: the vocal, over the backing track unless that is muted (Ctrl+E).") {
                    self.ask_export();
                }
            });
            if ready {
                let name = self.file_name();
                ui.add(egui::Label::new(RichText::new(name).color(t.fg3)).selectable(false).truncate());
            }
        });
        let title = if ready { format!("{} - FreqEnforcer", self.file_name()) } else { "FreqEnforcer".into() };
        if self.title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone())); // for the taskbar and Alt+Tab
            self.title = title;
        }
    }

    /// Without a system frame the edges have to be grabbed here. Drawn last, so they win over what lies under them.
    fn window_edges(&self, ui: &mut Ui) {
        use egui::{CursorIcon as C, ResizeDirection as D};
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)) {
            return;
        }
        let w = ctx.content_rect();
        ui.painter().rect_stroke(w, 0.0, (1.0, self.theme().line), egui::StrokeKind::Inside);
        let (e, c) = (4.0, 10.0);
        let x = [w.left()..=w.left() + c, w.left() + c..=w.right() - c, w.right() - c..=w.right()];
        let y = [w.top()..=w.top() + c, w.top() + c..=w.bottom() - c, w.bottom() - c..=w.bottom()];
        let (top, bottom) = (w.top()..=w.top() + e, w.bottom() - e..=w.bottom());
        let (left, right) = (w.left()..=w.left() + e, w.right() - e..=w.right());
        let both = |a: &std::ops::RangeInclusive<f32>, b: &std::ops::RangeInclusive<f32>| Rect::from_x_y_ranges(a.clone(), b.clone());
        for (k, (rect, dir, cursor)) in [
            (both(&x[1], &top), D::North, C::ResizeNorth),
            (both(&x[1], &bottom), D::South, C::ResizeSouth),
            (both(&left, &y[1]), D::West, C::ResizeWest),
            (both(&right, &y[1]), D::East, C::ResizeEast),
            // corners are thin along both edges, so the close button keeps its corner
            (both(&x[0], &top), D::NorthWest, C::ResizeNorthWest),
            (both(&left, &y[0]), D::NorthWest, C::ResizeNorthWest),
            (both(&x[2], &top), D::NorthEast, C::ResizeNorthEast),
            (both(&right, &y[0]), D::NorthEast, C::ResizeNorthEast),
            (both(&x[0], &bottom), D::SouthWest, C::ResizeSouthWest),
            (both(&left, &y[2]), D::SouthWest, C::ResizeSouthWest),
            (both(&x[2], &bottom), D::SouthEast, C::ResizeSouthEast),
            (both(&right, &y[2]), D::SouthEast, C::ResizeSouthEast),
        ]
        .into_iter()
        .enumerate()
        {
            let r = ui.interact(rect, ui.scope_id().with(("edge", k)), Sense::DRAG).on_hover_cursor(cursor);
            if r.hovered() && ctx.input(|i| i.pointer.primary_pressed()) {
                ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    fn file_name(&self) -> String {
        let name = self.project.as_ref().unwrap_or(&self.audio).file_name().unwrap_or_default().to_string_lossy();
        if self.song != self.saved { format!("{name}, not saved") } else { name.into() }
    }

    /// Returns where the menus end.
    fn menus(&mut self, ui: &mut Ui) -> f32 {
        fn item(ui: &mut Ui, on: bool, label: &str, keys: &str) -> bool {
            ui.add_enabled(on, egui::Button::new(label).shortcut_text(keys)).clicked()
        }
        let ready = self.src.is_some();
        let bar = egui::MenuBar::new().ui(ui, |ui| {
            ui.spacing_mut().button_padding = vec2(8.0, 3.0);
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.menu_button("File", |ui| {
                ui.set_min_width(216.0);
                if item(ui, true, "Open\u{2026}", "Ctrl+O") {
                    self.ask_open();
                }
                let recent = self.prefs.recent.clone();
                ui.add_enabled_ui(!recent.is_empty(), |ui| {
                    ui.menu_button("Open recent", |ui| {
                        for path in recent {
                            if item(ui, true, &path.file_name().unwrap_or_default().to_string_lossy(), "") {
                                self.open(path);
                            }
                        }
                    });
                });
                ui.separator();
                let has = self.song.bgm.is_some();
                if item(ui, ready, if has { "Replace backing track\u{2026}" } else { "Add backing track\u{2026}" }, "") {
                    self.ask_bgm();
                }
                if item(ui, has, "Remove backing track", "") {
                    self.song.bgm = None;
                }
                ui.separator();
                if item(ui, ready, "Save project", "Ctrl+S") {
                    self.save(false);
                }
                if item(ui, ready, "Save project as\u{2026}", "Ctrl+Shift+S") {
                    self.save(true);
                }
                if item(ui, ready, "Export WAV\u{2026}", "Ctrl+E") {
                    self.ask_export();
                }
                ui.separator();
                if item(ui, true, "Exit", "Alt+F4") {
                    close_window(ui.ctx());
                }
            });
            ui.menu_button("Edit", |ui| {
                ui.set_min_width(216.0);
                if item(ui, !self.undo.is_empty(), "Undo", "Ctrl+Z") {
                    self.step_history(true);
                }
                if item(ui, !self.redo.is_empty(), "Redo", "Ctrl+Y") {
                    self.step_history(false);
                }
                ui.separator();
                if item(ui, !self.sel.is_empty(), "Cut", "Ctrl+X") {
                    self.copy(ui.ctx());
                    self.delete();
                }
                if item(ui, !self.sel.is_empty(), "Copy", "Ctrl+C") {
                    self.copy(ui.ctx());
                }
                if item(ui, self.can_paste(), "Paste at the playhead", "Ctrl+V") {
                    self.paste();
                }
                if item(ui, !self.sel.is_empty(), "Delete", "Del") {
                    self.delete();
                }
                ui.separator();
                if item(ui, ready, "Select every note", "Ctrl+A") {
                    self.sel = (0..self.song.notes.len()).collect();
                }
                if item(ui, !self.sel.is_empty(), "Mute or unmute", "X") {
                    self.toggle_mute();
                }
                if item(ui, !self.sel.is_empty(), "Reset to how it was sung", "") {
                    self.reset(&self.sel.clone());
                }
            });
            ui.menu_button("View", |ui| {
                ui.set_min_width(216.0);
                for (theme, name) in Theme::ALL {
                    if ui.radio(self.prefs.theme == theme, name).clicked() {
                        self.set_theme(ui.ctx(), theme);
                    }
                }
                ui.separator();
                for zoom in [1.0, 1.25, 1.5, 1.75, 2.0] {
                    if ui.radio((self.prefs.zoom - zoom).abs() < 0.01, format!("Size {:.0} %", zoom * 100.0)).clicked() {
                        self.prefs.zoom = zoom;
                        ui.ctx().set_zoom_factor(zoom);
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.prefs.quick, "Quick controls by selected notes");
                ui.checkbox(&mut self.limiter_open, "Harmonic limiter pane");
                ui.separator();
                if item(ui, ready, "Zoom to the selection", "Z") {
                    self.view.fit = true;
                }
            });
            let r = ui.button("Help");
            let r = self.hinted(r, "How to trim, move, stretch and cut, and every shortcut (F1).");
            if r.clicked() {
                self.help = !self.help;
            }
            r.rect.right()
        });
        bar.inner
    }

    fn transport(&mut self, ui: &mut Ui) {
        let t = self.theme();
        ui.spacing_mut().item_spacing.x = 2.0;
        if self.glyph_button(ui, false, Glyph::Start, "Back to the start", "Back to the start (Home).") {
            self.seek(0.0);
            self.view.x0 = 0.0;
        }
        let playing = self.playing();
        let (glyph, label) = if playing { (Glyph::Stop, "Stop") } else { (Glyph::Play, "Play") };
        if self.glyph_button(ui, playing, glyph, label, "Play from the playhead, or stop (Space). Click the ruler to move the playhead.") {
            self.toggle_play();
        }
        if self.glyph_button(ui, self.looping, Glyph::Loop, "Loop", "Repeat the selected notes, or the whole recording if none is selected (L).") {
            self.looping = !self.looping;
        }
        ui.add_space(4.0);
        let now = self.playhead();
        let beats = ((now - self.song.grid_start) / self.song.beat()).max(0.0);
        let bar = self.song.beats_per_bar as f64;
        let place = format!("{}.{}", (beats / bar) as i64 + 1, (beats % bar) as i64 + 1);
        let time = format!("{:02}:{:06.3}", (now / 60.0) as i64, now % 60.0);
        for (text, width, hint) in [(time, 84.0, "Time of the playhead, in minutes and seconds."), (place, 50.0, "Bar and beat of the playhead.")] {
            let (rect, r) = ui.allocate_exact_size(vec2(width, 24.0), Sense::hover());
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
            ui.painter().rect_filled(rect, 2.0, t.bg0);
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, &text, bold(14.0), if ui.is_enabled() { t.fg1 } else { t.fg_off });
            self.hinted(r, hint);
        }
        ui.add_space(4.0);
        let plain = |v: f64, _: RangeInclusive<usize>| format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
        let d = DragValue::new(&mut self.song.bpm).update_while_editing(false).range(20.0..=400.0).speed(0.1).custom_formatter(plain).suffix(" BPM");
        let r = ui.add_sized([74.0, 24.0], d);
        ui.ctx().accesskit_node_builder(r.id, |node| node.set_label("Tempo"));
        self.hinted(r, "Tempo of the grid. Drag, or click and type.");
        ui.add_space(4.0);
        if self.button(ui, self.original, "Original", "Hear the vocal without tuning or time stretching, and without the backing track (O).") {
            self.toggle_original();
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(self.src.is_some(), |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(DragValue::new(&mut self.song.beats_per_bar).update_while_editing(false).range(1..=12).speed(0.05).suffix(" beats"));
                self.hinted(r, "Beats in a bar.");
                ui.label("Bar 1 at");
                let r = ui.add(DragValue::new(&mut self.song.grid_start).update_while_editing(false).range(-60.0..=600.0).speed(0.002).fixed_decimals(3).suffix(" s"));
                self.hinted(r, "Where the first bar starts. Shift this until the grid lines up with the recording.");
                if self.button(ui, false, "Here", "Start bar 1 at the playhead.") {
                    self.song.grid_start = self.cursor;
                }
                let grids = [(1.0, "1/4"), (0.5, "1/8"), (1.0 / 3.0, "1/8 T"), (0.25, "1/16"), (1.0 / 6.0, "1/16 T"), (0.125, "1/32")];
                let mut v = self.song.grid;
                self.choice(ui, "Grid", 62.0, &mut v, &grids, "Step of the time grid, as a note value. T is triplets.");
                self.song.grid = v;
                if self.button(ui, self.snap_time, "Snap time", "Notes you drag or paste start on the grid, and the backing track's beat lands on it. Alt while dragging turns it off.") {
                    self.snap_time = !self.snap_time;
                }
                self.quantise_menu(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    use PitchEngine as P;
                    use StretchEngine as S;
                    let stretch = [(S::Lockstep, "Lockstep"), (S::Turnstile, "Turnstile"), (S::MonoPlus, "Mono+"), (S::SpeechPlus, "Speech+"), (S::Rubberband, "Rubber Band")];
                    let pitch = [(P::Lockstep, "Lockstep"), (P::Turnstile, "Turnstile"), (P::World, "WORLD"), (P::Psola, "PSOLA (Praat)"), (P::Ratchet, "Ratchet")];
                    let mut v = self.song.stretch_engine;
                    self.choice(ui, "Stretch", 92.0, &mut v, &stretch, "The engine that changes timing. Lockstep is the default; try another if a stretch sounds wrong.");
                    self.song.stretch_engine = v;
                    let mut v = self.song.pitch_engine;
                    self.choice(ui, "Pitch", 104.0, &mut v, &pitch, "The engine that changes pitch and formants. Lockstep is the default; try another if a note sounds wrong. Ratchet lets formants move with the pitch, for hard tuning.");
                    self.song.pitch_engine = v;
                    if v == P::Ratchet {
                        let r = ui.add(DragValue::new(&mut self.song.hardness).update_while_editing(false).range(0.0..=100.0).speed(0.5).fixed_decimals(0));
                        let l = ui.label("Hardness");
                        self.hinted(r.labelled_by(l.id), "How fast Ratchet pulls to a note's pitch. 100 is at once, 0 takes about a tenth of a second.");
                    }
                });
            });
        });
    }

    fn combo<T: Copy + PartialEq>(&mut self, ui: &mut Ui, id: &str, width: f32, v: &mut T, all: &[(T, &str)]) -> Response {
        let name = all.iter().find(|a| a.0 == *v).map_or("", |a| a.1);
        let combo = egui::ComboBox::from_id_salt(id).width(width).selected_text(name);
        combo.show_ui(ui, |ui| all.iter().for_each(|a| drop(ui.selectable_value(v, a.0, a.1)))).response
    }

    fn choice<T: Copy + PartialEq>(&mut self, ui: &mut Ui, label: &str, width: f32, v: &mut T, all: &[(T, &str)], hint: &str) {
        // the label goes on the left either way
        let (r, l) = if ui.layout().main_dir() == egui::Direction::RightToLeft {
            let r = self.combo(ui, label, width, v, all);
            (r, ui.label(label))
        } else {
            let l = ui.label(label);
            (self.combo(ui, label, width, v, all), l)
        };
        self.hinted(r.labelled_by(l.id), hint);
    }

    pub fn who(&self) -> String {
        match self.sel.len() {
            0 => "all notes".into(),
            1 => "1 note".into(),
            n => format!("{n} notes"),
        }
    }

    fn quantise_menu(&mut self, ui: &mut Ui) {
        let r = ui.menu_button("Quantise", |ui| {
            ui.set_width(220.0);
            ui.label(format!("Moves the vowels of {} to the grid.", self.who()));
            ui.add(egui::Slider::new(&mut self.quantise, 0.0..=100.0).fixed_decimals(0).suffix(" %").text("Strength"));
            if ui.button("Quantise time").clicked() {
                let sel = self.targets();
                let duration = self.src.as_ref().map_or(0.0, |s| s.duration());
                self.song.quantise(&sel, self.quantise / 100.0, duration);
                ui.close();
            }
        });
        self.hinted(r.response, "Move the selected notes to the beat.");
    }

    /// Key, strength and the button that does it, for the selection or everything. The whole job for a first-time user.
    fn enforce(&mut self, ui: &mut Ui) {
        let t = self.theme();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Enforce").font(bold(15.0)).color(t.fg1));
            ui.label(RichText::new(self.who()).color(t.fg2));
        });
        ui.horizontal(|ui| {
            let l = self.row_label(ui, "Key");
            let roots: Vec<(usize, &str)> = NAMES.iter().copied().enumerate().collect();
            let mut v = self.song.root;
            let r = self.combo(ui, "root", 46.0, &mut v, &roots).labelled_by(l.id);
            self.hinted(r, "Root note of the key.");
            self.song.root = v;
            let scales: Vec<(usize, &str)> = SCALES.iter().map(|s| s.0).enumerate().collect();
            let mut v = self.song.scale;
            let r = self.combo(ui, "scale", ui.available_width(), &mut v, &scales).labelled_by(l.id);
            self.hinted(r, "Scale that notes are pulled to. Rows outside it are darker. Chromatic allows every note.");
            self.song.scale = v;
        });
        ui.horizontal(|ui| {
            self.row_label(ui, "");
            if self.button(ui, false, "Find key", "Guess the key from the notes that were sung. Check it by ear: related keys share most notes.") {
                match self.song.find_key() {
                    Some(k) => {
                        (self.song.root, self.song.scale) = k;
                        self.message = Some((format!("The notes fit {} {} best.", NAMES[k.0], SCALES[k.1].0.to_lowercase()), false));
                    }
                    None => self.message = Some(("There are no pitched notes to find a key from.".into(), false)),
                }
            }
            if self.button(ui, self.snap_pitch, "Snap drags", "Notes you drag land on the key. Alt while dragging turns it off.") {
                self.snap_pitch = !self.snap_pitch;
            }
        });
        ui.horizontal(|ui| {
            self.row_label(ui, "Strength");
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding.x = 6.0;
            for (name, amounts, hint) in STYLES {
                if self.button(ui, self.prefs.enforce == amounts, name, hint) {
                    self.prefs.enforce = amounts;
                }
            }
        });
        let [mut centre, mut drift, mut wobble] = self.prefs.enforce;
        self.number(ui, "Onto the note", &mut centre, 0.0..=100.0, 0.0, 0, "%", "How far each note moves to the nearest note of the key.");
        self.number(ui, "Remove drift", &mut drift, 0.0..=100.0, 0.0, 0, "%", "How much of the slow sliding is taken out.");
        self.number(ui, "Remove wobble", &mut wobble, 0.0..=100.0, 0.0, 0, "%", "How much of the sung vibrato and shake (modulation) is taken out.");
        self.prefs.enforce = [centre, drift, wobble];
        ui.add_space(2.0);
        let size = vec2(ui.available_width(), 30.0);
        if self.hero(ui, "Enforce pitch", size, &format!("Pull {} onto the key with these amounts. Ctrl+Z takes it back.", self.who())) {
            let sel = self.targets();
            self.song.correct_pitch(&sel, centre / 100.0);
            for i in sel {
                let n = &mut self.song.notes[i];
                if n.pitched {
                    (n.drift, n.modulation) = (1.0 - drift / 100.0, 1.0 - wobble / 100.0);
                }
            }
        }
    }

    fn rail(&mut self, ui: &mut Ui) {
        let t = self.theme();
        ui.spacing_mut().item_spacing.y = 1.0;
        for (group, tool, name, key, hint) in TOOLS {
            if !group.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(group).font(bold(11.0)).color(t.fg3));
            }
            let on = self.tool == tool;
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::click());
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, name));
            let p = ui.painter();
            if on {
                p.rect(rect, 4.0, t.key, (1.0, t.ink), egui::StrokeKind::Inside); // the tool in hand is a pressed key
            } else if r.hovered() {
                p.rect_filled(rect, 4.0, t.bg3);
            }
            if r.has_focus() {
                p.rect_stroke(rect, 4.0, (2.0, t.accent), egui::StrokeKind::Inside);
            }
            let (fg, dim) = if on { (t.ink, t.ink) } else { (t.fg1, t.fg3) };
            crate::art::icon(p, rect.left_center() + vec2(15.0, 0.0), tool, if on { t.ink } else { t.fg2 });
            let font = if on { bold(12.0) } else { egui::FontId::proportional(12.0) };
            p.text(rect.left_center() + vec2(32.0, 0.0), egui::Align2::LEFT_CENTER, name, font, fg);
            p.text(rect.right_center() - vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, key.name(), egui::FontId::proportional(11.0), dim);
            if self.hinted(r, hint).clicked() {
                self.tool = tool;
            }
        }
    }

    fn row_label(&self, ui: &mut Ui, text: &str) -> Response {
        let label = egui::Label::new(RichText::new(text).color(self.theme().fg2)).selectable(false).sense(Sense::click());
        ui.allocate_ui_with_layout(vec2(86.0, 24.0), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(86.0, 24.0));
            ui.add(label)
        })
        .inner
    }

    /// A labelled number box: drag, click to type, right-click to reset. The fill runs from the neutral value.
    fn number(&mut self, ui: &mut Ui, label: &str, v: &mut f64, range: RangeInclusive<f64>, neutral: f64, decimals: usize, unit: &str, hint: &str) -> bool {
        let t = self.theme();
        let before = *v;
        ui.horizontal(|ui| {
            let l = self.row_label(ui, label);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
            let x = |v: f64| rect.left() + rect.width() * ((v - range.start()) / (range.end() - range.start())).clamp(0.0, 1.0) as f32;
            ui.painter().rect_filled(rect, 2.0, t.bg2);
            let (a, b) = (x(neutral).min(x(*v)), x(neutral).max(x(*v)));
            ui.painter().rect_filled(Rect::from_x_y_ranges(a..=b, rect.y_range()), 2.0, t.fill);
            let speed = (range.end() - range.start()) / rect.width() as f64;
            let format = |v: f64, _: RangeInclusive<usize>| format!("{v:.decimals$}").replace('-', "\u{2212}");
            let parse = |s: &str| s.trim().trim_end_matches(unit.trim()).trim().replace('\u{2212}', "-").parse::<f64>().ok();
            let w = &mut ui.visuals_mut().widgets; // clear, so the fill shows through
            for state in [&mut w.inactive, &mut w.hovered, &mut w.active] {
                state.weak_bg_fill = Color32::TRANSPARENT;
            }
            let d = DragValue::new(v).update_while_editing(false).range(range.clone()).speed(speed).custom_formatter(format).custom_parser(parse);
            let r = ui.put(rect, d.suffix(format!("\u{2009}{unit}"))).labelled_by(l.id);
            if r.secondary_clicked() || l.secondary_clicked() {
                *v = neutral;
            }
            self.hinted(l, hint);
            self.hinted(r, hint);
        });
        *v != before
    }

    /// A setting of the selected notes: the first one's value, and whether the others differ.
    pub fn shared(&mut self, get: fn(&mut Note) -> &mut f64) -> (f64, bool) {
        let targets = self.targets();
        let first = *get(&mut self.song.notes[targets[0]]);
        (first, targets.iter().any(|&i| *get(&mut self.song.notes[i]) != first))
    }

    /// One setting of the selected notes. Changing it sets all of them.
    fn field(&mut self, ui: &mut Ui, label: &str, get: fn(&mut Note) -> &mut f64, range: RangeInclusive<f64>, neutral: f64, scale: f64, unit: &str, hint: &str) {
        let (first, mixed) = self.shared(get);
        let label = if mixed { format!("{label} *") } else { label.into() };
        let mut v = first * scale;
        let decimals = if range.end() - range.start() < 50.0 { 1 } else { 0 };
        if self.number(ui, &label, &mut v, range, neutral, decimals, unit, hint) {
            self.targets().iter().for_each(|&i| *get(&mut self.song.notes[i]) = v / scale);
        }
    }

    /// Heading that opens and closes a part of the panel. A dot marks a part with edits in it, so nothing hides.
    fn section(&mut self, ui: &mut Ui, name: &str, edited: impl Fn(&Note) -> bool) -> bool {
        let t = self.theme();
        let open = self.prefs.sections.iter().any(|s| s == name);
        let edited = self.targets().iter().any(|&i| edited(&self.song.notes[i]));
        ui.add_space(3.0);
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::DisclosureTriangle, true, open, name));
        let p = ui.painter();
        p.hline(rect.x_range(), rect.top(), (1.0, t.line));
        if r.hovered() || r.has_focus() {
            p.rect_filled(rect.shrink2(vec2(0.0, 1.0)), 2.0, t.bg3);
        }
        let c = rect.left_center() + vec2(6.0, 0.0);
        let tri = if open { [(-4.0, -2.0), (4.0, -2.0), (0.0, 3.0)] } else { [(-2.0, -4.0), (3.0, 0.0), (-2.0, 4.0)] };
        p.add(egui::Shape::convex_polygon(tri.map(|v| c + vec2(v.0, v.1)).to_vec(), t.fg3, egui::Stroke::NONE));
        let text = p.text(rect.left_center() + vec2(16.0, 0.0), egui::Align2::LEFT_CENTER, name, bold(12.0), t.fg2);
        if edited {
            p.circle_filled(text.right_center() + vec2(9.0, 0.5), 3.0, t.accent);
        }
        let hint = if open { "Click to close this part." } else { "Click to open this part. A blue dot means something in it was changed." };
        if self.hinted(r, hint).clicked() {
            match open {
                true => self.prefs.sections.retain(|s| s != name),
                false => self.prefs.sections.push(name.into()),
            }
        }
        open
    }

    fn inspector(&mut self, ui: &mut Ui) {
        if self.song.notes.is_empty() {
            return;
        }
        ui.spacing_mut().item_spacing.y = 2.0;
        self.enforce(ui);
        ui.add_space(8.0);
        ui.separator();
        ui.add_space(2.0);
        let t = self.theme();
        let targets = self.targets();
        let first = self.song.notes[targets[0]].clone();
        let title = match self.sel.len() {
            0 => format!("All {} notes", self.song.notes.len()),
            1 => format!("Note {} of {}", self.sel[0] + 1, self.song.notes.len()),
            n => format!("{n} notes"),
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(title).font(bold(15.0)).color(t.fg1));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.button(ui, false, "Reset", "Put the notes back to how and where they were sung.") {
                    self.reset(&targets);
                }
                if self.button(ui, targets.iter().all(|&i| self.song.notes[i].mute), "Mute", "Silence the notes (X).") {
                    let on = targets.iter().any(|&i| !self.song.notes[i].mute);
                    targets.iter().for_each(|&i| self.song.notes[i].mute = on);
                }
            });
        });
        if self.sel.len() == 1 {
            ui.horizontal(|ui| {
                let l = self.row_label(ui, "Pitch");
                let mut p = first.pitch;
                let name = |v: f64, _: RangeInclusive<usize>| format!("{} {:+.0} ct", note_name(v), (v - v.round()) * 100.0).replace('-', "\u{2212}");
                let d = DragValue::new(&mut p).update_while_editing(false).range(0.0..=127.0).speed(0.02).custom_formatter(name).custom_parser(parse_note);
                let r = ui.add_enabled_ui(first.pitched, |ui| ui.add_sized([ui.available_width(), 24.0], d)).inner.labelled_by(l.id);
                self.hinted(r, "Pitch centre. Click and type a note name such as F#3, or F#3 +20 for cents.");
                self.song.notes[targets[0]].pitch = p;
            });
            let sung = if first.pitched {
                format!("Sung {} {:+.0} ct", note_name(first.orig), (first.orig - first.orig.round()) * 100.0).replace('-', "\u{2212}")
            } else {
                "No pitch: breath or consonant".into()
            };
            let speed = first.len() / (first.src.1 - first.src.0);
            ui.label(RichText::new(format!("{sung}, {:.0} ms, {:.0} % length", first.len() * 1000.0, speed * 100.0)).size(11.0).color(t.fg3));
        }
        if self.section(ui, "Pitch", |n| (n.modulation, n.drift, n.transition) != (1.0, 1.0, 50.0)) {
            self.field(ui, "Modulation", |n| &mut n.modulation, -100.0..=300.0, 100.0, 100.0, "%", "Sung vibrato and fast movement. 100 % as sung, 0 % none.");
            self.field(ui, "Drift", |n| &mut n.drift, -100.0..=300.0, 100.0, 100.0, "%", "Slow wandering of the pitch. 100 % as sung, 0 % none.");
            self.field(ui, "Transition", |n| &mut n.transition, 0.0..=400.0, 50.0, 1.0, "ms", "Length of the glide into the next note.");
        }
        if self.section(ui, "Sound", |n| n.formant != 0.0 || n.breath + n.clean + n.rollback + n.low_cut > 0.0 || n.ceilings.iter().any(|c| *c < 0.0)) {
            self.field(ui, "Formant", |n| &mut n.formant, -12.0..=12.0, 0.0, 1.0, "st", "Up for a smaller, brighter voice, down for a bigger, darker one. The pitch stays.");
            self.field(ui, "Breathiness", |n| &mut n.breath, 0.0..=100.0, 0.0, 1.0, "%", "Adds breath noise that pulses with the voice, and softens the upper harmonics.");
            self.field(ui, "Cleanliness", |n| &mut n.clean, 0.0..=100.0, 0.0, 1.0, "%", "Removes noise between the harmonics of the edited pitch.");
            self.field(ui, "HF rollback", |n| &mut n.rollback, 0.0..=100.0, 0.0, 1.0, "%", "Leaves the highs out of Cleanliness: from 22 kHz at 0 % down to 2 kHz at 100 %.");
            self.field(ui, "Low cut", |n| &mut n.low_cut, 0.0..=100.0, 0.0, 1.0, "%", "Removes rumble under each note. 100 % cuts just below that note's own pitch.");
            let on = first.ceilings.iter().filter(|c| **c < 0.0).count();
            let label = if on > 0 { format!("Harmonic limiter ({on})") } else { "Harmonic limiter".into() };
            if self.button(ui, self.limiter_open, &label, "Open the per-note harmonic limiter: turn down single harmonics that stick out.") {
                self.limiter_open = !self.limiter_open;
            }
        }
        if self.section(ui, "Added vibrato", |n| n.vibrato.depth > 0.0) {
            self.field(ui, "Depth", |n| &mut n.vibrato.depth, 0.0..=200.0, 0.0, 1.0, "ct", "Depth of the added vibrato in cents either side. 0 is off.");
            self.field(ui, "Rate", |n| &mut n.vibrato.rate, 1.0..=12.0, 5.5, 1.0, "Hz", "Speed of the added vibrato.");
            self.field(ui, "From", |n| &mut n.vibrato.from, 0.0..=100.0, 30.0, 100.0, "%", "Where in the note the vibrato starts.");
            self.field(ui, "To", |n| &mut n.vibrato.to, 0.0..=100.0, 100.0, 100.0, "%", "Where in the note the vibrato ends.");
        }
        if self.section(ui, "Level", |n| [n.gain_db, n.sibilant_db, n.fade_in, n.fade_out] != [0.0; 4]) {
            self.field(ui, "Gain", |n| &mut n.gain_db, -40.0..=12.0, 0.0, 1.0, "dB", "Volume of the note.");
            self.field(ui, "Sibilants", |n| &mut n.sibilant_db, -40.0..=12.0, 0.0, 1.0, "dB", "Volume of s, sh and t sounds inside the note.");
            self.field(ui, "Fade in", |n| &mut n.fade_in, 0.0..=1000.0, 0.0, 1.0, "ms", "Fade at the start of the note.");
            self.field(ui, "Fade out", |n| &mut n.fade_out, 0.0..=1000.0, 0.0, 1.0, "ms", "Fade at the end of the note.");
        }
        if self.section(ui, "Time", |n| n.attack != 0.0) {
            self.field(ui, "Attack", |n| &mut n.attack, -100.0..=100.0, 0.0, 100.0, "%", "Speeds up or slows down the first 80 ms of the note.");
        }
    }

    /// Puts notes back as sung; a note only moves back as far as its neighbours leave room.
    pub fn reset(&mut self, targets: &[usize]) {
        for &i in targets {
            let out = self.song.notes[i].out;
            self.song.notes[i].reset();
            self.song.notes[i].out = out;
        }
        for &i in targets {
            let n = &self.song.notes[i];
            let (start, end) = (n.src.0 + n.home - n.out.0, n.src.1 + n.home - n.out.1);
            if start < 0.0 {
                self.song.move_edge(i, false, start);
                self.song.move_edge(i, true, end);
            } else {
                self.song.move_edge(i, true, end);
                self.song.move_edge(i, false, start);
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let t = self.theme();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(r) = &self.rendered {
                    let peak = r.mix.as_ref().map_or(r.peak, |m| m.peak);
                    let over = peak > 1.0;
                    let text = if peak > 0.0 { format!("Peak {:.1} dB", 20.0 * peak.log10()) } else { "Silent".into() };
                    let text = if over { format!("{text}, too loud") } else { text };
                    ui.label(RichText::new(text.replace('-', "\u{2212}")).color(if over { t.warn } else { t.fg2 }));
                }
                if self.opening {
                    ui.label(RichText::new("Finding notes\u{2026}").color(t.fg1));
                } else if self.got != self.asked {
                    ui.label(RichText::new("Rendering\u{2026}").color(t.fg1));
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let (text, color) = match &self.message {
                        Some((m, true)) => (m.clone(), t.err),
                        Some((m, false)) => (m.clone(), t.fg1),
                        None => (self.hint.clone(), t.fg2),
                    };
                    ui.add(egui::Label::new(RichText::new(text).color(color)).truncate());
                });
            });
        });
    }

    /// What a new user needs to know, and every shortcut for everyone else.
    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.help {
            return;
        }
        let t = self.theme();
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(16);
        let modal = egui::Modal::new(egui::Id::unique("help")).frame(frame).show(ctx, |ui| {
            ui.set_width(760.0);
            let prose = |text: &str| RichText::new(text).size(14.0);
            let title = |text: &str| RichText::new(text).font(bold(18.0)).color(t.fg1);
            let height = (ctx.content_rect().height() - 120.0).max(120.0);
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.label(title("Editing notes"));
                ui.label(prose("What a drag does depends on the tool you pick on the left. Click the tool or press its key first."));
                ui.add_space(4.0);
                egui::Grid::new("edits").num_columns(3).spacing([20.0, 6.0]).show(ui, |ui| {
                    for (what, tool, how) in EDITS {
                        let (_, _, name, key, _) = TOOLS.into_iter().find(|t| t.1 == tool).unwrap();
                        ui.label(RichText::new(what).font(bold(14.0)).color(t.fg1));
                        ui.label(RichText::new(format!("{name} tool ({})", key.name())).font(bold(14.0)).color(t.accent));
                        ui.label(prose(how));
                        ui.end_row();
                    }
                });
                ui.add_space(12.0);
                ui.label(title("Tuning a vocal"));
                for (i, step) in START.iter().enumerate() {
                    ui.label(prose(&format!("{}. {}: {}", i + 1, step.0, step.1)));
                }
                ui.label(prose("Every ivory bar is a sung note; the line through it is its pitch. Orange means off the key. Grey boxes are breaths and consonants."));
                ui.label(prose("The text at the bottom of the window explains whatever the pointer is on. Right-click a value to reset it."));
                ui.add_space(8.0);
                ui.collapsing("All tools and shortcuts", |ui| {
                    egui::Grid::new("shortcuts").num_columns(6).spacing([16.0, 2.0]).min_row_height(20.0).show(ui, |ui| {
                        ui.spacing_mut().interact_size.y = 18.0;
                        let all: Vec<(&str, &str)> = TOOLS.iter().map(|t| (t.3.name(), t.2)).chain(SHORTCUTS).collect();
                        for row in all.chunks(3) {
                            for (key, what) in row {
                                ui.label(RichText::new(*key).font(bold(12.0)).color(t.fg1));
                                ui.label(*what);
                            }
                            ui.end_row();
                        }
                    });
                });
            });
            ui.add_space(8.0);
            ui.button("Close").clicked()
        });
        if modal.inner || modal.should_close() {
            self.help = false;
        }
    }

    /// The window before anything is open: what to do, and the last files.
    fn welcome(&mut self, ui: &mut Ui) {
        let t = self.theme();
        let room = ui.available_height();
        ui.vertical_centered(|ui| {
            ui.add_space((room * 0.5 - 250.0).max(12.0));
            let (mark, _) = ui.allocate_exact_size(vec2(104.0, 100.0), Sense::hover());
            crate::art::mark(ui.painter(), mark, t);
            ui.add_space(12.0);
            if self.opening {
                ui.label(RichText::new("Finding the notes\u{2026}").font(bold(20.0)).color(t.fg1));
                return;
            }
            ui.label(RichText::new("Drop a vocal here").font(bold(20.0)).color(t.fg1));
            ui.label(RichText::new("One voice at a time: WAV, FLAC, MP3, OGG, M4A or AIFF").color(t.fg2));
            ui.add_space(8.0);
            if self.hero(ui, "Open a file", vec2(160.0, 32.0), "Open a recording or a project (Ctrl+O).") {
                self.ask_open();
            }
            ui.add_space(24.0);
            let size = vec2(184.0, 96.0);
            let (row, _) = ui.allocate_exact_size(vec2(size.x * 3.0, size.y), Sense::hover());
            for (i, (title, text)) in START.into_iter().enumerate() {
                let key = Rect::from_min_size(row.min + vec2(i as f32 * size.x, 0.0), size);
                let p = ui.painter();
                p.rect(key, 8.0, t.key, (2.0, t.ink), egui::StrokeKind::Inside);
                let head = p.layout(format!("{}  {title}", i + 1), bold(14.0), t.ink, size.x - 24.0);
                let below = key.min + vec2(12.0, 14.0 + head.size().y);
                p.galley(key.min + vec2(12.0, 10.0), head, t.ink);
                p.galley(below, p.layout(text.into(), egui::FontId::proportional(12.0), t.ink, size.x - 24.0), t.ink);
            }
            if !self.prefs.recent.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new("Last opened").font(bold(12.0)).color(t.fg2));
                for path in self.prefs.recent.clone() {
                    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let r = ui.add(egui::Button::new(name).frame(false));
                    if self.hinted(r, &path.to_string_lossy()).clicked() {
                        self.open(path);
                    }
                }
            }
        });
    }

    fn unsaved_dialog(&mut self, ctx: &egui::Context) {
        let Some(next) = self.next.clone() else { return };
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("unsaved")).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.heading("Save your edits?");
            ui.label("The project has changes that are not saved.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                for (name, a) in [("Save", 0), ("Discard", 1), ("Cancel", 2)] {
                    if ui.button(name).clicked() {
                        answer = Some(a);
                    }
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            answer = Some(2);
        }
        match answer {
            Some(0) if !self.save(false) => {}
            Some(0 | 1) => {
                self.next = None;
                self.saved = self.song.clone();
                match next {
                    Next::Open(p) => self.open_now(p),
                    Next::Quit => {
                        self.quitting = true;
                        close_window(ctx);
                    }
                }
            }
            Some(_) => self.next = None,
            None => {}
        }
    }

    fn receive(&mut self) {
        while let Ok(done) = self.done.try_recv() {
            match done {
                Done::Open(r) => {
                    self.opening = false;
                    match r {
                        Ok(o) => self.opened(o),
                        Err(e) => self.message = Some((e, true)),
                    }
                }
                Done::Bgm(path, r) => self.bgm_loaded(path, r),
                Done::Render(_, id) if id != self.asked => {} // a newer one is on its way, perhaps of another recording
                Done::Render(r, id) => {
                    self.got = id;
                    match r {
                        Ok(r) => self.rendered = Some(Arc::new(r)),
                        Err(e) => {
                            // an export now would write something else than what is on screen
                            (self.rendered, self.export) = (None, None);
                            self.message = Some((e, true));
                        }
                    }
                    self.feed();
                }
            }
        }
        self.export_when_ready();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.receive();
        if self.message.is_some() && ctx.input(|i| i.pointer.any_pressed()) {
            self.message = None;
        }
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_path_buf())) {
            self.open(p);
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.song != self.saved {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.next = Some(Next::Quit);
        }
        self.shortcuts(&ctx);
        self.refresh_curve();
        let t = self.theme();
        let bar = egui::Frame::new().fill(t.bg1).inner_margin(egui::Margin::symmetric(8, 6));
        // the panels below decide the hint, so the status bar shows the one from the frame before
        egui::Panel::bottom("status").resizable(false).exact_size(24.0).frame(bar.inner_margin(egui::Margin::symmetric(8, 2))).show(ui, |ui| self.status_bar(ui));
        let shown = std::mem::take(&mut self.hint);
        if self.src.is_some() {
            self.hint = TOOLS.iter().find(|t| t.1 == self.tool).map_or("", |t| t.4).into();
        }
        let title = egui::Frame::new().fill(t.bg1);
        egui::Panel::top("title").resizable(false).exact_size(36.0).frame(title).show(ui, |ui| self.title_bar(ui));
        egui::Panel::top("bar").resizable(false).frame(bar).show(ui, |ui| self.top_bar(ui));
        if self.src.is_some() {
            egui::Panel::left("tools").resizable(false).exact_size(140.0).frame(bar).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.rail(ui));
            });
            egui::Panel::right("inspector").resizable(false).exact_size(264.0).frame(bar).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.inspector(ui));
            });
            if self.limiter_open {
                egui::Panel::bottom("limiter").resizable(true).default_size(190.0).size_range(120.0..=400.0).frame(bar).show(ui, |ui| self.limiter(ui));
            }
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.bg0)).show(ui, |ui| {
            if self.src.is_some() {
                self.editor(ui);
            } else {
                self.welcome(ui);
            }
        });
        self.window_edges(ui);
        self.help_window(&ctx);
        self.unsaved_dialog(&ctx);
        self.commit(&ctx);
        if self.hint != shown {
            ctx.request_repaint();
        }
        if self.playing() {
            self.cursor = self.playhead();
            self.set_range();
            ctx.request_repaint();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "prefs", &self.prefs);
    }
}

/// eframe acts on the command in the next frame, and an idle window has none.
fn close_window(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    ctx.request_repaint();
}

/// A limiter setting touches the same harmonics of every selected note.
pub fn set_ceiling(notes: &mut [Note], targets: &[usize], harmonic: usize, db: f64) {
    debug_assert!(harmonic < HARMONICS);
    targets.iter().for_each(|&i| notes[i].ceilings[harmonic] = db);
}

fn open_file(path: &Path) -> Result<Opened, String> {
    if path.extension().is_none_or(|e| !e.eq_ignore_ascii_case("freq")) {
        let src = Source::load(path)?;
        return Ok(Opened { src: Arc::new(src), audio: path.into(), project: None });
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("Cannot open the project: {e}"))?;
    let mut project: Project = serde_json::from_str(&text).map_err(|_| "This is not a FreqEnforcer project, or it is damaged.".to_string())?;
    if !(1..=2).contains(&project.version) {
        return Err("This project was made by a newer FreqEnforcer.".into());
    }
    // the recording may have moved together with the project
    let beside = path.with_file_name(project.audio.file_name().unwrap_or_default());
    let audio = [project.audio.clone(), beside].into_iter().find(|p| p.is_file());
    let audio = audio.ok_or_else(|| format!("The recording is missing: {}", project.audio.display()))?;
    let src = Source::load(&audio)?;
    if !project.song.fits(&src) {
        return Err(format!("{} is not the recording this project was made with.", audio.display()));
    }
    if let Some(bgm) = &mut project.song.bgm
        && !bgm.path.is_file()
    {
        let beside = path.with_file_name(bgm.path.file_name().unwrap_or_default());
        if beside.is_file() {
            bgm.path = beside;
        }
    }
    Ok(Opened { src: Arc::new(src), audio, project: Some((path.into(), project.song)) })
}

fn worker(inbox: Receiver<Job>, outbox: Sender<Done>, ctx: egui::Context) {
    let mut renderer = Renderer::default();
    let mut current: Option<Arc<Source>> = None;
    while let Ok(first) = inbox.recv() {
        let mut jobs = vec![first];
        jobs.extend(inbox.try_iter());
        let newest = jobs.iter().rposition(|j| matches!(j, Job::Render(..)));
        for (i, job) in jobs.into_iter().enumerate() {
            let done = match job {
                Job::Open(path) => {
                    let r = catch_unwind(|| open_file(&path)).unwrap_or_else(|_| Err("Opening failed because of a bug in FreqEnforcer.".into()));
                    Done::Open(r)
                }
                Job::Bgm(path) => {
                    let r = catch_unwind(|| Backing::load(&path)).unwrap_or_else(|_| Err("Opening failed because of a bug in FreqEnforcer.".into()));
                    Done::Bgm(path, r.map(Arc::new))
                }
                Job::Render(..) if Some(i) != newest => continue, // only the latest edit matters
                Job::Render(src, song, id, backing) => {
                    if current.as_ref().is_none_or(|c| !Arc::ptr_eq(c, &src)) {
                        renderer = Renderer::default();
                        current = Some(src.clone());
                    }
                    let r = catch_unwind(AssertUnwindSafe(|| {
                        let mut r = renderer.render(&src, &song);
                        r.mix = backing.zip(song.bgm.as_ref()).map(|(b, at)| mix(&r.audio, src.sr, &b, at));
                        r
                    }));
                    Done::Render(r.map_err(|_| "This edit could not be rendered because of a bug in FreqEnforcer. Undo it to go on.".into()), id)
                }
            };
            if outbox.send(done).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    }
}

/// 24-bit WAV. Returns whether it had to be turned down to avoid clipping.
fn write_wav(path: &Path, x: &[f32], channels: u16, sr: u32, peak: f32) -> Result<bool, hound::Error> {
    let spec = hound::WavSpec { channels, sample_rate: sr, bits_per_sample: 24, sample_format: hound::SampleFormat::Int };
    let gain = if peak > 1.0 { 0.989 / peak } else { 1.0 };
    let mut w = hound::WavWriter::create(path, spec)?;
    for v in x {
        w.write_sample((v * gain * 8_388_607.0).round() as i32)?;
    }
    w.finalize()?;
    Ok(peak > 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_come_back_and_wrong_ones_are_refused() {
        let dir = std::env::temp_dir().join(format!("freqenforcer-project-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |name: &str, s: &Source| {
            write_wav(&dir.join(name), &s.x, 1, s.sr, 0.0).unwrap();
            dir.join(name)
        };
        let audio = wav("voice.wav", &crate::source::tests::sing(&[(57.0, 0.5, 0.0), (60.0, 0.5, 0.0)]));
        let short = wav("short.wav", &crate::source::tests::sing(&[(57.0, 0.3, 0.0)]));
        let mut song = Song::new(open_file(&audio).unwrap().src.notes.clone());
        (song.notes[1].pitch, song.notes[1].ceilings[3], song.bpm) = (62.5, -7.0, 137.0);
        let project = |audio: PathBuf, song: &Song| {
            let text = serde_json::to_string(&Project { version: 1, audio, song: song.clone() }).unwrap();
            std::fs::write(dir.join("a.freq"), text).unwrap();
            open_file(&dir.join("a.freq"))
        };
        assert!(project(audio.clone(), &song).unwrap().project.unwrap().1 == song);
        assert!(project("Z:/moved/voice.wav".into(), &song).is_ok(), "finds the recording beside the project");
        assert!(project(short, &song).is_err());
        // cuts and the backing track come back, and a moved backing track is found beside the project
        let mut cut = song.clone();
        cut.delete(open_file(&audio).unwrap().src.duration(), &[0]);
        cut.bgm = Some(Bgm { path: "Z:/moved/voice.wav".into(), start: -1.0, trim: (0.0, 1.0), gain_db: -3.0, mute: true });
        let back = project(audio.clone(), &cut).unwrap().project.unwrap().1;
        assert!(back.tape == cut.tape && back.bgm.unwrap().path == audio);
        assert!(project("Z:/gone.wav".into(), &song).is_err());
        std::fs::write(dir.join("a.freq"), "{}").unwrap();
        assert!(open_file(&dir.join("a.freq")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_never_clips() {
        let path = std::env::temp_dir().join(format!("freqenforcer-test-{}.wav", std::process::id()));
        assert!(write_wav(&path, &[0.5, -2.0, 1.0], 1, 44100, 2.0).unwrap());
        let y: Vec<i32> = hound::WavReader::open(&path).unwrap().samples().map(|s| s.unwrap()).collect();
        std::fs::remove_file(&path).unwrap();
        assert!((y[1] as f32 / 8_388_607.0 + 0.989).abs() < 1e-4 && (y[0] as f32 / 8_388_607.0 - 0.247).abs() < 1e-3);
    }
}
