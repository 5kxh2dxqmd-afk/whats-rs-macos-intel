use super::*;
use std::io::Write;
use std::process::{Child, Command as Process, Stdio};
use std::time::Instant;

#[derive(Default)]
pub(super) struct State {
    pub edit: Option<(String, String, Vec<String>)>,
    pub selected: Vec<String>,
    pub suggestions: Vec<(String, String)>,
    pub voice: Option<Voice>,
    pub playback: Option<(String, Playback)>,
}

impl State {
    pub fn targets(&self, text: &str) -> Vec<String> {
        self.selected.iter().filter(|id| {
            let tag = format!("@{}", id.split('@').next().unwrap_or_default());
            text.match_indices(&tag).any(|(i, _)| {
                !text[..i].ends_with(char::is_alphanumeric)
                    && !text[i + tag.len()..].starts_with(char::is_alphanumeric)
            })
        }).cloned().collect()
    }
}

fn content(text: &str) -> text_editor::Content {
    let mut draft = text_editor::Content::with_text(text);
    draft.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
    draft
}

impl App {
    pub(super) fn amend(&mut self, id: String) -> Task<Message> {
        self.menu = None;
        self.cancel_amend();
        let Some(m) = self.message(&id).filter(|m| m.from_me && m.kind == "text" && m.status >= 2) else { return Task::none() };
        let draft = content(&m.text);
        let tags = m.mentions.iter().map(|m| m.id.clone()).collect();
        self.composer.edit = Some((id, self.draft.text(), std::mem::replace(&mut self.composer.selected, tags)));
        self.composer.suggestions.clear();
        self.draft = draft;
        if let Some(t) = &mut self.thread { t.reply = None; }
        operation::focus(COMPOSER)
    }

    pub(super) fn cancel_amend(&mut self) {
        if let Some((_, draft, tags)) = self.composer.edit.take() {
            self.draft = content(&draft);
            self.composer.selected = tags;
            self.composer.suggestions.clear();
        }
    }

    pub(super) fn update_mentions(&mut self) {
        self.composer.suggestions.clear();
        let Some(t) = self.thread.as_ref().filter(|t| t.chat.ends_with("@g.us")) else { return };
        let text = self.draft.text();
        self.composer.selected = self.composer.targets(&text);
        let Some((prefix, query)) = text.rsplit_once('@') else { return };
        if (!prefix.is_empty() && !prefix.ends_with(char::is_whitespace)) || query.contains(char::is_whitespace) { return; }
        let query = query.to_lowercase();
        self.composer.suggestions = self.store.group_people(&t.chat).unwrap_or_default().into_iter()
            .filter(|(id, name)| name.to_lowercase().contains(&query) || id.starts_with(&query))
            .take(5).collect();
    }

    pub(super) fn choose_mention(&mut self, id: String) -> Task<Message> {
        if !self.composer.suggestions.iter().any(|(key, _)| key == &id) { return Task::none(); }
        if let Some((prefix, _)) = self.draft.text().rsplit_once('@') {
            let user = id.split('@').next().unwrap_or_default();
            self.draft = content(&format!("{prefix}@{user} "));
            if !self.composer.selected.contains(&id) { self.composer.selected.push(id); }
        }
        self.composer.suggestions.clear();
        operation::focus(COMPOSER)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Action { Record, Stop, Preview, Cancel, Send, Tick }

pub(super) struct Playback(Child);

impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl App {
    pub(super) fn play_note(&mut self, id: String, path: String) {
        if self.composer.playback.take().is_some_and(|(old,_)| old == id) { return; }
        if self.side.locked || self.call.is_some() || self.composer.voice.is_some() { return; }
        match tool("ffplay").args(["-nodisp","-autoexit","-protocol_whitelist","file","-f","ogg","-i"]).arg(path).spawn() {
            Ok(child) => self.composer.playback = Some((id, Playback(child))),
            Err(_) => self.problem = Some("Install FFplay to play voice notes.".into()),
        }
    }
}

fn tool(name: &str) -> Process {
    let mut cmd = Process::new(std::env::var_os(format!("{}_PATH", name.to_uppercase())).unwrap_or_else(|| name.into()));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    cmd
}

pub(super) struct Voice {
    path: PathBuf,
    capture: Option<Child>,
    player: Option<Child>,
    pub started: Instant,
    pub stopping: bool,
}

fn terminate(child: &mut Option<Child>) {
    if let Some(mut child) = child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        terminate(&mut self.capture);
        terminate(&mut self.player);
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Voice {
    pub fn recording(&self) -> bool { self.capture.is_some() }

    fn start(dir: &Path) -> Result<Self, &'static str> {
        let devices = tool("ffmpeg").args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"])
            .stderr(Stdio::piped()).output().map_err(|_| "Install FFmpeg to record voice notes.")?;
        let list = String::from_utf8_lossy(&devices.stderr);
        let mic = list.lines().find(|s| s.trim().ends_with("(audio)")).and_then(|s| s.split('"').nth(1))
            .ok_or("No microphone found. Check Windows microphone permissions.")?;
        std::fs::create_dir_all(dir).map_err(|_| "Cannot create the voice note folder.")?;
        let path = dir.join(format!("draft-{}-{}.ogg", std::process::id(), chrono::Utc::now().timestamp_micros()));
        let capture = tool("ffmpeg").stdin(Stdio::piped()).args(["-hide_banner", "-nostats", "-n", "-f", "dshow", "-i",
            &format!("audio={mic}"), "-t", "300", "-ac", "1", "-ar", "16000", "-c:a", "libopus", "-b:a", "32k", "-f", "ogg"])
            .arg(&path).spawn().map_err(|_| "Cannot start voice recording.")?;
        Ok(Self { path, capture: Some(capture), player: None, started: Instant::now(), stopping: false })
    }

    fn tick(&mut self) -> Result<(), &'static str> {
        if let Some(child) = self.capture.as_mut()
            && let Some(status) = child.try_wait().map_err(|_| "Recording failed.")? {
            self.capture = None;
            if !status.success() || self.path.metadata().map_or(true, |m| m.len() < 200) {
                return Err("No audio recorded. Check microphone permissions and FFmpeg Opus support.");
            }
        }
        if let Some(child) = self.player.as_mut() && child.try_wait().ok().flatten().is_some() { self.player = None; }
        Ok(())
    }
}

impl App {
    pub(super) fn voice_action(&mut self, action: Action) {
        if matches!(action, Action::Cancel) { self.composer.voice = None; return; }
        let Some(t) = &self.thread else { return };
        if self.side.locked || self.call.is_some() { return; }
        if matches!(action, Action::Record) && self.composer.voice.is_none() {
            self.composer.playback = None;
            let Some(db) = self.store.path() else { return };
            let Some(dir) = db.parent() else { return };
            match Voice::start(&dir.join("voice")) {
                Ok(v) => self.composer.voice = Some(v),
                Err(s) => self.problem = Some(s.into()),
            }
            return;
        }
        if let Some((_, player)) = &mut self.composer.playback && matches!(action, Action::Tick)
            && !matches!(player.0.try_wait(), Ok(None)) { self.composer.playback = None; }
        let Some(v) = self.composer.voice.as_mut() else { return };
        match action {
            Action::Tick => if let Err(e) = v.tick() {
                self.problem = Some(e.into());
                self.composer.voice = None;
            },
            Action::Stop if !v.stopping => {
                v.stopping = true;
                if let Some(input) = v.capture.as_mut().and_then(|c| c.stdin.as_mut())
                    && input.write_all(b"q\n").is_err() { self.composer.voice = None; }
            }
            Action::Preview if !v.recording() => {
                terminate(&mut v.player);
                match tool("ffplay").args(["-nodisp", "-autoexit", "-i"]).arg(&v.path).spawn() {
                    Ok(child) => v.player = Some(child),
                    Err(_) => self.problem = Some("Install FFplay to preview voice notes.".into()),
                }
            }
            Action::Send if !v.recording() => {
                terminate(&mut v.player);
                let path = v.path.with_file_name(format!("voice-{}.ogg", chrono::Utc::now().timestamp_micros()));
                if std::fs::rename(&v.path, &path).is_err() {
                    self.problem = Some("Could not save the voice note.".into());
                    return;
                }
                self.composer.voice = None;
                self.tell(Command::Voice { chat: t.chat.clone(), path });
            }
            _ => {}
        }
    }
}
