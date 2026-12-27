use crate::{
    access, cli,
    controller::{self, Journal, Mode},
    devices::{self, Adapter, Profile},
    settings,
};
use anyhow::{Result, ensure};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use std::{
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
mod home;
mod navigation;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Step {
    #[default]
    Devices,
    Mode,
    Review,
}
#[derive(Default)]
struct App {
    host: Option<crate::bridge::host::Host>,
    details: Option<String>,
    adapters: Vec<Adapter>,
    previous: Vec<Adapter>,
    seconds: f64,
    selected: usize,
    profile: Profile,
    mode: Mode,
    step: Step,
    help: bool,
    saved: Option<Journal>,
    installed: bool,
    probe: Option<Receiver<(String, Result<()>)>>,
    probe_due: bool,
    worker_error: Option<String>,
    verification_error: Option<String>,
    admin: bool,
    owner: bool,
    live: bool,
    message: String,
    job: Option<Receiver<Result<Outcome>>>,
}
enum Outcome {
    Message(String),
    Diagnostics(String),
    Started(Mode),
    Stopped,
}
impl App {
    fn new(resume: Option<(Profile, Mode)>) -> Result<Self> {
        let resume_requested = resume.is_some();
        let service = settings::load::<Profile>(settings::SERVICE)?;
        let fallback = if service.is_some() {
            Mode::Autostart
        } else {
            Mode::Temporary
        };
        let (profile, mode) = resume.unwrap_or((
            service
                .or(settings::load(settings::LAST)?)
                .unwrap_or_default(),
            fallback,
        ));
        let mut a = Self {
            admin: access::admin(),
            profile,
            mode,
            ..Default::default()
        };
        if resume_requested && a.admin {
            a.step = Step::Review;
        }
        a.refresh(0.)?;
        if a.profile.uplink.is_empty()
            && let Some(id) = devices::suggest_uplink(&a.adapters)
        {
            a.profile.select_uplink(id);
        }
        Ok(a)
    }
    fn verify_if_needed(&mut self, changed: bool) {
        self.probe_due |= changed;
        if !self.admin || self.job.is_some() {
            return;
        }
        let Some(j) = self.saved.as_ref() else { return };
        if self.probe.is_some() || !self.probe_due {
            return;
        }
        let record = j.clone();
        let (tx, rx) = mpsc::channel();
        self.probe = Some(rx);
        self.probe_due = false;
        thread::spawn(move || {
            use crate::bridge::{self, Backend, Windows};
            let result = (|| -> Result<()> {
                ensure!(
                    controller::confirmed(&record),
                    "Controller not responding. Check WinSwitch status."
                );
                ensure!(
                    bridge::check_active(&Windows.inventory()?, &record.session),
                    "Auto-reconnect pending. Check cables, adapter IDs and WinSwitch status."
                );
                Ok(())
            })();
            let _ = tx.send((record.id, result));
        });
    }
    fn finish_probe(&mut self) -> bool {
        let Some(rx) = &self.probe else { return false };
        match rx.try_recv() {
            Ok((id, result)) if self.saved.as_ref().is_some_and(|j| j.id == id) => {
                self.live = result.is_ok();
                self.verification_error = result.err().map(|e| format!("{e:#}"));
            }
            Err(mpsc::TryRecvError::Empty) => return false,
            _ => {}
        }
        self.probe = None;
        true
    }
    fn refresh(&mut self, seconds: f64) -> Result<()> {
        let selected = self.adapters.get(self.selected).map(|d| &d.guid);
        let mut rows = devices::enumerate()?;
        let current = controller::journal()?;
        let session_changed = self.saved.as_ref().map(|j| &j.id) != current.as_ref().map(|j| &j.id);
        let bridge_changed = self
            .saved
            .as_ref()
            .map(|j| (&j.session.bridge, &j.session.pending))
            != current
                .as_ref()
                .map(|j| (&j.session.bridge, &j.session.pending));
        let warning = controller::last_error().filter(|text| {
            current.is_some() || text.starts_with("Host protection stopped switching.")
        });
        let warning_changed = warning != self.worker_error;
        self.worker_error = warning;
        if session_changed {
            self.details = None;
            self.verification_error = None;
            self.step = if current.is_some() {
                Step::Review
            } else {
                Step::Devices
            };
            self.help = false;
            if self.saved.is_some() {
                self.live = false;
                self.owner = false;
            }
        }
        self.saved = current;
        self.host = self.saved.as_ref().map(controller::host_status);
        self.installed = settings::load::<Profile>(settings::SERVICE)?.is_some();
        if let Some(j) = &self.saved {
            self.profile = j.session.profile.clone();
            self.mode = j.mode;
        } else {
            self.owner = false;
            self.live = false;
        }
        for id in self.profile.members().into_iter().filter(|s| !s.is_empty()) {
            if !rows.iter().any(|a| a.guid == id) {
                rows.push(Adapter {
                    name: format!("Missing {:.9}", id),
                    guid: id,
                    ..Default::default()
                })
            }
        }
        self.selected = rows
            .iter()
            .position(|a| Some(&a.guid) == selected)
            .unwrap_or_default();
        self.previous = std::mem::replace(&mut self.adapters, rows);
        self.seconds = seconds;
        let changed = self.adapters.len() != self.previous.len()
            || self.adapters.iter().zip(&self.previous).any(|(now, old)| {
                now.guid != old.guid
                    || now.index != old.index
                    || now.connected != old.connected
                    || now.enabled != old.enabled
            });
        self.verify_if_needed(
            changed || session_changed || bridge_changed || warning_changed || seconds == 0.,
        );
        Ok(())
    }
    fn launch(&mut self, job: impl FnOnce() -> Result<Outcome> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.message = "Checking Windows configuration...".into();
        self.job = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(job());
        });
    }
    fn complete(&mut self) -> Result<bool> {
        let Some(rx) = &self.job else {
            return Ok(false);
        };
        let out = match rx.try_recv() {
            Ok(x) => x,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(_) => Err(anyhow::anyhow!("Controller operation interrupted")),
        };
        self.job = None;
        self.message = match out {
            Ok(Outcome::Message(s)) => s,
            Ok(Outcome::Diagnostics(text)) => {
                self.details = Some(text);
                String::new()
            }
            Ok(Outcome::Started(mode)) => {
                self.owner = mode == Mode::Temporary;
                self.live = true;
                "Controller started. Verify connectivity on the client.".into()
            }
            Ok(Outcome::Stopped) => return Ok(true),
            Err(e) => format!("{e:#}"),
        };
        self.refresh(0.)?;
        Ok(false)
    }
    fn check(&self) -> Result<()> {
        self.profile.validate()?;
        for id in self.profile.members() {
            ensure!(
                self.adapters.iter().any(|a| a.enabled && a.guid == id),
                "A selected adapter is disabled or missing. Adjust the device selection."
            )
        }
        Ok(())
    }
    fn confirm(&mut self) -> Result<bool> {
        self.check()?;
        if !self.admin {
            cli::elevate(Some((&self.profile, self.mode)))?;
            return Ok(true);
        }
        let profile = self.profile.clone();
        let mode = self.mode;
        self.launch(move || {
            controller::start(&profile, mode)?;
            Ok(Outcome::Started(mode))
        });
        Ok(false)
    }
}

pub fn run(resume: Option<(Profile, Mode)>) -> Result<()> {
    let mut app = App::new(resume)?;
    let mut terminal = ratatui::init();
    let result = (|| -> Result<()> {
        let mut last = Instant::now();
        let mut dirty = true;
        loop {
            if dirty {
                terminal.draw(|frame| home::draw(frame, &app))?;
                dirty = false
            }
            if event::poll(Duration::from_millis(120))? {
                match event::read()? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        let size = terminal.size()?;
                        if size.width < 46 || size.height < 14 {
                            if matches!(key.code, KeyCode::Char('q' | 'Q')) && app.key(key)? {
                                break;
                            }
                            continue;
                        }
                        if key.code == KeyCode::Enter
                            && app.step == Step::Review
                            && !app.help
                            && app.saved.is_none()
                            && !home::review_fits(&app, size.width, size.height)
                        {
                            continue;
                        }
                        match app.key(key) {
                            Ok(true) => break,
                            Err(e) => app.message = format!("{e:#}"),
                            _ => {}
                        }
                        dirty = true
                    }
                    Event::Resize(..) => dirty = true,
                    _ => {}
                }
            }
            if app.job.is_some() {
                if app.complete()? {
                    break;
                }
                dirty |= app.job.is_none();
            }
            dirty |= app.finish_probe();
            if last.elapsed() >= Duration::from_secs(1) {
                if let Err(e) = app.refresh(last.elapsed().as_secs_f64()) {
                    app.message = format!("{e:#}")
                }
                last = Instant::now();
                dirty = true;
            }
        }
        Ok(())
    })();
    ratatui::restore();
    result
}
