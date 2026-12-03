//! Device actor: one thread owns the controller link, and the UI talks to it by message.
//!
//! - Commands go in over `std::sync::mpsc` via [`DeviceHandle`].
//! - Events come out over `async-channel`, so a gpui foreground task can `.await` them (CLI
//!   code can use `recv_blocking`).
//! - Pause/Resume/Stop act on a shared [`grbl::Control`] directly. They work while a job is
//!   blocking inside `grbl::stream`.
//!
//! A link I/O error mid-job (the CH340 board drops off USB under motor load and comes back on a
//! new COM number) emits `Disconnected` with the last acknowledged line, then the actor rescans
//! (`Reconnecting`) and reports `Recovered` with the resume line and whether the board rebooted.
//! The job continues on `ResumeJob`, after the user re-zeroed if needed. Outside a job, an I/O
//! error just ends the session.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use penkaku_core::profile::{BLACK, DeviceProfile, Rgb, colour_name};
use crate::grbl::{self, Control, GrblStatus, MachineSettings, StreamEvent, realtime};
use crate::transport::{self, Link};
use penkaku_core::{Error, Result};

/// How long the idle loop waits for a command before polling the link again.
const IDLE_TICK: Duration = Duration::from_millis(50);
const STATUS_EVERY: Duration = Duration::from_millis(250);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// After a link drop: rescan this often, for this long.
const RECONNECT_EVERY: Duration = Duration::from_secs(1);
const RECONNECT_FOR: Duration = Duration::from_secs(60);
/// Time for a rebooting Grbl_ESP32 to print its banner after the port reopens.
const BOOT_WAIT: Duration = Duration::from_millis(1500);
/// Lines a Grbl planner may hold beyond the last ack (Grbl_ESP32 `BLOCK_BUFFER_SIZE`).
pub const PLANNER_DEPTH: usize = 16;

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// `None` port: auto-detect the first known ChiXie USB-serial chip.
    Serial { port: Option<String>, baud: u32 },
    Telnet { ip: String, port: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pen {
    Up,
    Down,
}

/// A writing job: one G-code body per sheet. The actor pauses for a sheet change between pages.
#[derive(Debug, Clone, Default)]
pub struct Job {
    pub pages: Vec<String>,
    /// Document page number of `pages[0]` (书写此页 / 从第 N 页), so events name real pages.
    pub first_page: usize,
    /// Resume map per page: line index of each stroke's travel `G0` (`gcode::PageCode::
    /// stroke_lines`). Missing or empty → resume falls back to [`resume_point`].
    pub maps: Vec<Vec<usize>>,
    /// 多色绘制 per page: (line, colour) where each colour run starts (`PageCode::pens`). The
    /// actor pauses there with `AwaitingPen` unless that pen is already in the holder.
    pub pens: Vec<Vec<(usize, Rgb)>>,
}

#[derive(Debug)]
pub enum Command {
    Connect(Target),
    Disconnect,
    /// Raw line (console); replies come back as `Log`.
    Send(String),
    Jog { dx: f32, dy: f32, feed: f32 },
    Pen(Pen),
    Unlock,
    /// Pen up, then rapid to work origin.
    BackOrigin,
    /// `G92 X0 Y0`: make the current pen position the work origin.
    Zero,
    SetProfile(DeviceProfile),
    /// Read the machine's `$$` settings; answered with `Event::Machine`.
    QueryMachine,
    /// 固件参数: write `$key=value` for each pair in order, stopping at the first error, then
    /// read `$$` again (answered with `Event::Machine` either way).
    WriteSettings(Vec<(String, String)>),
    /// 恢复默认: `$RST=*`, then read `$$` again.
    ResetSettings,
    Run(Job),
    /// Next sheet (or pen) is in place; continue after `AwaitingSheet` / `AwaitingPen`.
    NextSheet,
    /// After `Event::Recovered`: continue the interrupted job.
    ResumeJob,
    /// Wakes the actor if it is waiting for a sheet; the stop itself is flagged on `Control`.
    Stop,
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dir {
    Tx,
    Rx,
}

#[derive(Debug, Clone, PartialEq)]
pub enum JobOutcome {
    Done,
    Stopped,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `info` holds the `$I` reply lines (firmware version etc.).
    Connected { port: String, info: Vec<String> },
    /// Link lost or closed. `last_line` is the last acknowledged line of the running page.
    Disconnected { reason: String, page: Option<usize>, last_line: Option<usize> },
    Status(GrblStatus),
    Log { dir: Dir, line: String },
    Progress { page: usize, pages: usize, done: usize, total: usize },
    /// Page `next` (0-based) is ready; swap the sheet, then send `NextSheet`.
    AwaitingSheet { next: usize },
    /// 换笔提示: the board is idle, pen up; put in the `colour` pen, then send `NextSheet`.
    AwaitingPen { page: usize, colour: Rgb, name: String },
    JobEnded { outcome: JobOutcome, page: usize, line: usize },
    Error(String),
    /// `$$` settings (reply to `Command::QueryMachine`).
    Machine(MachineSettings),
    /// The stream stalled on lost acknowledgements and recovered by itself.
    Resynced { page: usize, lost: usize },
    /// The link dropped mid-job; reconnect attempt `attempt` (1 s apart, up to 60 s).
    Reconnecting { attempt: u32 },
    /// Back after a drop. The job resumes at `line` of `page` on `Command::ResumeJob`. If
    /// `rebooted`, coordinates are lost: the user must jog to the paper origin and zero first.
    Recovered { page: usize, line: usize, rebooted: bool },
}

/// User-facing (Chinese) text for a device error; Grbl codes come with their meaning.
pub fn describe(e: &Error) -> String {
    match e {
        Error::Grbl { msg, .. } => format!("控制板报错 {msg}"),
        Error::Alarm(m) => format!("控制板报警 {m}"),
        Error::Timeout => "设备长时间没有应答".into(),
        Error::Api(m) if m == NOT_CONNECTED => "设备未连接".into(),
        other => other.to_string(),
    }
}

const NOT_CONNECTED: &str = "not connected";

/// Where to restart a page after a drop. `acked` lines were acknowledged, but up to
/// [`PLANNER_DEPTH`] of them may still have been queued, not drawn. Back up past those, then to
/// the pen-up that precedes the stroke there (`gcode::emit` writes one before every travel), so
/// the pen comes down only at a stroke start. Redraws at most a few strokes, never skips one.
pub fn resume_point(lines: &[String], acked: usize, pen_up: &str) -> usize {
    let surely_drawn = acked.saturating_sub(PLANNER_DEPTH).min(lines.len());
    lines[..surely_drawn].iter().rposition(|l| l.starts_with(pen_up)).unwrap_or(0)
}

/// How far (mm) the reported head position may lie from every candidate stroke before the
/// position is distrusted and resume falls back to [`resume_point`].
const RESUME_TOLERANCE_MM: f32 = 2.0;
/// Lines that may sit in the controller's RX buffer beyond the last ack (128 bytes).
const RX_DEPTH: usize = 8;

/// Line-exact resume (断点续写): restart at the stroke the head was on when the link dropped.
/// `strokes` is the page's resume map (line of each stroke's `G0`), `at` the head's work XY (last
/// report before the drop, or after reconnecting if the board kept power). Candidates are the
/// strokes the head could be on given the acks; the nearest one wins (the later on a tie: being
/// at a stroke's end means it is done). Returns the pen-up line before that stroke, so the
/// stream is pen up + travel + the identical tail. Without a usable map or position, or when the
/// position fits no candidate, falls back to the conservative [`resume_point`].
pub fn resume_at(lines: &[String], strokes: &[usize], acked: usize, at: Option<(f32, f32)>, pen_up: &str) -> usize {
    let fallback = resume_point(lines, acked, pen_up);
    let (Some(at), Some(&last)) = (at, strokes.last()) else { return fallback };
    if acked == 0 || last >= lines.len() || strokes.iter().any(|&s| s == 0 || !lines[s - 1].starts_with(pen_up)) {
        return fallback;
    }
    let stroke_of = |line: usize| strokes.partition_point(|&s| s <= line).checked_sub(1);
    let lo = stroke_of(acked.saturating_sub(PLANNER_DEPTH + 1)).unwrap_or(0);
    let Some(hi) = stroke_of((acked - 1 + RX_DEPTH).min(lines.len() - 1)) else { return fallback };
    // (distance to travel-in + stroke, distance to the stroke's last point) per candidate.
    let mut cand = Vec::new();
    let mut prev_end = lo.checked_sub(1).and_then(|p| stroke_points(lines, strokes, p).last().copied());
    for k in lo..=hi {
        let pts = stroke_points(lines, strokes, k);
        // The travel into the stroke counts as part of it (the pen is up there).
        let path: Vec<(f32, f32)> = prev_end.into_iter().chain(pts.iter().copied()).collect();
        // A dot (start = end) can't tell drawn from not yet drawn: never counts as finished.
        let end = match (pts.first(), pts.last()) {
            (Some(&s), Some(&e)) if s != e => dist_to_path(at, &[e]),
            _ => f32::MAX,
        };
        cand.push((k, dist_to_path(at, &path), end));
        prev_end = pts.last().copied().or(prev_end);
    }
    const EPS: f32 = 0.05;
    let best = cand.iter().map(|c| c.1).fold(f32::MAX, f32::min);
    if best > RESUME_TOLERANCE_MM {
        return fallback;
    }
    // Earliest match: strokes cross, and a later stroke through the same point is not drawn yet.
    let &(k, _, end) = cand.iter().find(|c| c.1 <= best + EPS).expect("best comes from cand");
    if end <= best + EPS {
        // At the stroke's last point: it is finished; go on with the next one.
        return strokes.get(k + 1).map_or(lines.len() - 1, |&s| s - 1);
    }
    strokes[k] - 1
}

/// Work XY from a status report: `WPos`, or `MPos` minus the work offset.
fn work_xy(st: &GrblStatus, wco: [f32; 3]) -> Option<(f32, f32)> {
    st.wpos.map(|w| (w[0], w[1])).or_else(|| st.mpos.map(|m| (m[0] - wco[0], m[1] - wco[1])))
}

/// Machine XYZ from a status report: `MPos`, or `WPos` plus the `WCO` sent with it.
fn machine_pos(st: &GrblStatus) -> Option<[f32; 3]> {
    st.mpos.or_else(|| {
        let (w, o) = (st.wpos?, st.wco?);
        Some(std::array::from_fn(|i| w[i] + o[i]))
    })
}

/// `G92` that puts the work origin back at machine position `origin` while the head stands at
/// machine position `at`: the head's work position is `at − origin` on each axis.
fn restore_line(at: [f32; 3], origin: [f32; 3]) -> String {
    format!("G92 X{:.3} Y{:.3} Z{:.3}", at[0] - origin[0], at[1] - origin[1], at[2] - origin[2])
}

/// XY of every `G0`/`G1` move in stroke `k`.
fn stroke_points(lines: &[String], strokes: &[usize], k: usize) -> Vec<(f32, f32)> {
    let end = strokes.get(k + 1).copied().unwrap_or(lines.len());
    lines[strokes[k]..end].iter().filter_map(|l| move_xy(l)).collect()
}

fn move_xy(line: &str) -> Option<(f32, f32)> {
    if !(line.starts_with("G0 ") || line.starts_with("G1 ")) {
        return None;
    }
    let word = |a: char| -> Option<f32> {
        let rest = &line[line.find(a)? + 1..];
        let end = rest.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(rest.len());
        rest[..end].parse().ok()
    };
    Some((word('X')?, word('Y')?))
}

fn dist_to_path(p: (f32, f32), path: &[(f32, f32)]) -> f32 {
    let seg = |a: (f32, f32), b: (f32, f32)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
        ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
    };
    match path {
        [] => f32::MAX,
        [a] => seg(*a, *a),
        _ => path.windows(2).map(|w| seg(w[0], w[1])).fold(f32::MAX, f32::min),
    }
}


pub type BoxLink = Box<dyn Link + Send>;
pub type Opener = Box<dyn FnMut(&Target) -> Result<(BoxLink, String)> + Send>;

/// Opens real serial / telnet links.
pub fn default_opener() -> Opener {
    Box::new(|t| match t {
        Target::Serial { port, baud } => {
            let name = match port {
                Some(p) => p.clone(),
                None => transport::list_ports()?
                    .into_iter()
                    .find(|p| p.known_device)
                    .map(|p| p.name)
                    .ok_or_else(|| Error::Io(std::io::Error::other("no ChiXie serial port found")))?,
            };
            Ok((Box::new(transport::open_serial(&name, *baud)?) as BoxLink, name))
        }
        Target::Telnet { ip, port } => {
            Ok((Box::new(transport::open_telnet(ip, *port)?) as BoxLink, format!("{ip}:{port}")))
        }
    })
}

/// Cheap to clone; dropping every handle does not stop the actor (send `Shutdown`).
#[derive(Clone)]
pub struct DeviceHandle {
    tx: Sender<Command>,
    ctl: Arc<Control>,
}

impl DeviceHandle {
    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }
    pub fn pause(&self) {
        self.ctl.pause();
    }
    pub fn resume(&self) {
        self.ctl.resume();
    }
    pub fn stop(&self) {
        self.ctl.cancel.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Command::Stop);
    }
}

/// Spawn the actor thread.
pub fn spawn(opener: Opener) -> (DeviceHandle, async_channel::Receiver<Event>, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let (ev_tx, ev_rx) = async_channel::unbounded();
    let ctl = Arc::new(Control::default());
    let actor = Actor { opener, rx, ev: ev_tx, ctl: ctl.clone(), link: None, profile: DeviceProfile::default(), target: None, last_mpos: None, last_wco: [0.0; 3], origin: None, zeroed: false, last_at: None, pen_held: BLACK, quit: false };
    let join = std::thread::Builder::new()
        .name("chixie-device".into())
        .spawn(move || actor.run())
        .expect("spawn device thread");
    (DeviceHandle { tx, ctl }, ev_rx, join)
}

struct Actor {
    opener: Opener,
    rx: Receiver<Command>,
    ev: async_channel::Sender<Event>,
    ctl: Arc<Control>,
    link: Option<BoxLink>,
    profile: DeviceProfile,
    /// Last connect target, reused to reconnect after a drop.
    target: Option<Target>,
    /// Last machine position reported during a job (reboot detection).
    last_mpos: Option<[f32; 3]>,
    /// Latest work coordinate offset (`WCO:`); zero until the board reports one.
    last_wco: [f32; 3],
    /// 设为原点 on all three axes: the machine position of work (0, 0, 0), i.e. the latest `WCO:`
    /// the board reported since connecting. Grbl keeps G92 in RAM only and a soft reset clears
    /// it, so the stop puts it back from here.
    origin: Option<[f32; 3]>,
    /// 设为原点 was pressed since connecting: every job first travels (pen up) to that origin,
    /// wherever the pen was jogged to meanwhile.
    zeroed: bool,
    /// Last work XY seen during a job (resume: where the head was).
    last_at: Option<(f32, f32)>,
    /// 多色绘制: the pen in the holder (black at job start).
    pen_held: Rgb,
    /// Shutdown arrived while a job was recovering.
    quit: bool,
}

impl Actor {
    fn emit(&self, e: Event) {
        let _ = self.ev.send_blocking(e);
    }

    fn run(mut self) {
        let mut last_poll = Instant::now();
        loop {
            match self.rx.recv_timeout(IDLE_TICK) {
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(c) => {
                    if let Err(e) = self.handle(c) {
                        self.fail(e, None, None);
                    }
                    if self.quit {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.link.is_some() {
                if last_poll.elapsed() >= STATUS_EVERY {
                    last_poll = Instant::now();
                    if let Err(e) = self.link_mut().write_all(&[realtime::STATUS]) {
                        self.fail(e, None, None);
                        continue;
                    }
                }
                if let Err(e) = self.drain() {
                    self.fail(e, None, None);
                }
            }
        }
    }

    fn link_mut(&mut self) -> &mut BoxLink {
        self.link.as_mut().expect("link checked by caller")
    }

    /// I/O errors drop the link; anything else is reported and the link is kept.
    fn fail(&mut self, e: Error, page: Option<usize>, last_line: Option<usize>) {
        match e {
            Error::Io(_) | Error::Serial(_) => {
                self.link = None;
                self.emit(Event::Disconnected { reason: e.to_string(), page, last_line });
            }
            other => self.emit(Event::Error(describe(&other))),
        }
    }

    /// Read whatever the controller has sent, without blocking past the link's read timeout.
    fn drain(&mut self) -> Result<()> {
        while let Some(l) = self.link_mut().read_line()? {
            self.report_line(l);
        }
        Ok(())
    }

    fn report_line(&mut self, l: String) {
        match GrblStatus::parse(&l) {
            Some(st) => {
                self.origin = st.wco.or(self.origin);
                self.emit(Event::Status(st))
            }
            None => self.emit(Event::Log { dir: Dir::Rx, line: l }),
        }
    }

    fn cmd(&mut self, line: &str) -> Result<()> {
        self.emit(Event::Log { dir: Dir::Tx, line: line.to_string() });
        let replies = grbl::command(self.link_mut().as_mut(), line, COMMAND_TIMEOUT)?;
        for l in replies {
            self.report_line(l);
        }
        Ok(())
    }

    fn query_machine(&mut self) -> Result<()> {
        self.emit(Event::Log { dir: Dir::Tx, line: "$$".into() });
        let lines = grbl::command(self.link_mut().as_mut(), "$$", COMMAND_TIMEOUT)?;
        self.emit(Event::Machine(MachineSettings::parse(lines.iter().map(String::as_str))));
        Ok(())
    }

    fn require_link(&self) -> Result<()> {
        if self.link.is_none() {
            return Err(Error::Api(NOT_CONNECTED.into()));
        }
        Ok(())
    }

    fn handle(&mut self, c: Command) -> Result<()> {
        match c {
            Command::Connect(t) => {
                (self.link, self.origin, self.zeroed) = (None, None, false);
                let (link, port) = (self.opener)(&t)?;
                self.target = Some(t);
                self.link = Some(link);
                let info = grbl::command(self.link_mut().as_mut(), "$I", COMMAND_TIMEOUT)?;
                self.emit(Event::Connected { port, info });
            }
            Command::Disconnect => {
                if self.link.take().is_some() {
                    self.emit(Event::Disconnected { reason: "closed".into(), page: None, last_line: None });
                }
            }
            Command::SetProfile(p) => self.profile = p,
            Command::NextSheet | Command::Stop | Command::ResumeJob => {} // only meaningful inside a job
            Command::Shutdown => unreachable!("handled in run"),
            other => {
                self.require_link()?;
                match other {
                    Command::Send(l) => self.cmd(&l)?,
                    Command::Jog { dx, dy, feed } => self.cmd(&format!("$J=G21G91X{dx:.3}Y{dy:.3}F{feed:.0}"))?,
                    Command::Pen(p) => self.cmd(&self.pen_line(p))?,
                    Command::Unlock => self.cmd("$X")?,
                    Command::QueryMachine => self.query_machine()?,
                    Command::WriteSettings(pairs) => {
                        let written = pairs.iter().try_for_each(|(k, v)| self.cmd(&format!("${k}={v}")));
                        self.query_machine()?;
                        written?;
                    }
                    Command::ResetSettings => {
                        let reset = self.cmd("$RST=*");
                        self.query_machine()?;
                        reset?;
                    }
                    Command::BackOrigin => {
                        self.cmd(&self.pen_line(Pen::Up))?;
                        self.cmd("G90G0 X0Y0")?;
                    }
                    Command::Zero => {
                        // Z keeps its offset (the pen heights are absolute work Z); the board
                        // reports the new WCO in its next status, which records all three axes.
                        self.cmd("G92 X0 Y0")?;
                        self.zeroed = true;
                        if let Some(st) = self.poll_status(|st| st.wco.is_some())? {
                            self.origin = st.wco;
                        }
                    }
                    Command::Run(job) => self.run_job(job),
                    _ => unreachable!(),
                }
            }
        }
        Ok(())
    }

    fn pen_line(&self, p: Pen) -> String {
        let code = if p == Pen::Up { self.profile.pen_up_cmd() } else { self.profile.pen_down_cmd() };
        format!("{code} F{:.0}", self.profile.travel_speed)
    }

    fn run_job(&mut self, job: Job) {
        self.ctl.reset();
        // Drop sheet-change wakeups queued before this job started.
        while let Ok(Command::Stop | Command::NextSheet | Command::ResumeJob) = self.rx.try_recv() {}
        self.last_mpos = None;
        self.last_at = None;
        self.pen_held = BLACK;
        // After 设为原点, start from that origin (pen up), wherever the pen was jogged to since.
        if self.zeroed
            && let Err(e) = self.park()
        {
            return match e {
                Error::Io(_) | Error::Serial(_) => self.fail(e, Some(job.first_page), Some(0)),
                e => self.emit(Event::JobEnded { outcome: JobOutcome::Failed(describe(&e)), page: job.first_page, line: 0 }),
            };
        }
        self.run_pages(&job, 0, None);
    }

    /// Stream `job.pages[from..]` with sheet changes in between. `resume = Some(line)` starts page
    /// `from` at that line (a pen-up, see [`resume_point`]) without a sheet prompt.
    fn run_pages(&mut self, job: &Job, from: usize, resume: Option<usize>) {
        let pages = job.first_page + job.pages.len();
        for i in from..job.pages.len() {
            let page = job.first_page + i;
            if i > 0 && !(i == from && resume.is_some()) {
                self.emit(Event::AwaitingSheet { next: page });
                match self.wait_for_sheet() {
                    Ok(true) => {}
                    Ok(false) => return self.end_stopped(page, 0),
                    Err(e) => return self.recover(job, i, 0, true, e),
                }
            }
            let lines: Vec<String> = job.pages[i].lines().filter_map(grbl::clean_line).collect();
            let total = lines.len();
            // A resumed page restates absolute mode (custom pen-up commands may not carry G90).
            let (skip, mut prelude): (usize, &[&str]) = match resume {
                Some(s) if i == from => (s.min(total), &["G90"]),
                _ => (0, &[]),
            };
            // 多色绘制: pen stops at or after the start line (the map holds only if cleaning
            // dropped no line, like the resume map).
            let stops: Vec<(usize, Rgb)> = match job.pens.get(i) {
                Some(p) if job.pages[i].lines().count() == total => p.iter().copied().filter(|s| s.0 >= skip && s.0 < total).collect(),
                _ => Vec::new(),
            };
            let mut start = skip;
            // The page end closes the last segment (no colour, no pause).
            for (line, colour) in stops.into_iter().map(|(l, c)| (l, Some(c))).chain([(total, None)]) {
                let change = colour.filter(|&c| c != self.pen_held);
                if line < total && change.is_none() {
                    continue;
                }
                // Before a pen change the board must be idle: `G4 P0` is acknowledged only once
                // the planner has run empty.
                let acked = match self.stream_range(page, pages, total, &lines[start..line], start, prelude, change.is_some()) {
                    Ok(a) => a,
                    Err((acked, Error::Cancelled)) => return self.end_stopped(page, acked),
                    Err((acked, e @ (Error::Io(_) | Error::Serial(_)))) => return self.recover(job, i, acked, false, e),
                    Err((acked, e)) => {
                        return self.emit(Event::JobEnded { outcome: JobOutcome::Failed(describe(&e)), page, line: acked + 1 });
                    }
                };
                (start, prelude) = (line, &[]);
                if let Some(colour) = change {
                    self.emit(Event::AwaitingPen { page, colour, name: colour_name(colour) });
                    match self.wait_for_sheet() {
                        Ok(true) => self.pen_held = colour,
                        Ok(false) => return self.end_stopped(page, acked),
                        Err(e) => return self.recover(job, i, acked, false, e),
                    }
                }
            }
        }
        // Park: pen up, then back to the origin, so the next sheet can go in.
        let last = pages.saturating_sub(1);
        if let Err(e) = self.park() {
            return self.fail(e, Some(last), None);
        }
        self.emit(Event::JobEnded { outcome: JobOutcome::Done, page: last, line: 0 });
    }

    /// Stream `lines` (page lines `base..` of `page_lines`) after `prelude`, plus `G4 P0` when
    /// `sync`. Returns the page line count acknowledged so far, also on error.
    #[allow(clippy::too_many_arguments)]
    fn stream_range(&mut self, page: usize, pages: usize, page_lines: usize, lines: &[String], base: usize, prelude: &[&str], sync: bool) -> std::result::Result<usize, (usize, Error)> {
        let end = base + lines.len();
        let mut acked = base;
        let mut mpos = None;
        let (mut wco, mut at, mut origin) = (self.last_wco, self.last_at, self.origin);
        let ev = self.ev.clone();
        let feed = prelude.iter().copied().chain(lines.iter().map(String::as_str)).chain(sync.then_some("G4 P0"));
        let link = self.link.as_mut().expect("checked by require_link").as_mut();
        let r = grbl::stream(link, feed, &self.ctl, |e| {
            let out = match e {
                StreamEvent::Progress { done, .. } => {
                    acked = (base + done).saturating_sub(prelude.len()).clamp(base, end);
                    Event::Progress { page, pages, done: acked, total: page_lines }
                }
                StreamEvent::Status(st) => {
                    mpos = st.mpos.or(mpos);
                    wco = st.wco.unwrap_or(wco);
                    origin = st.wco.or(origin);
                    at = work_xy(&st, wco).or(at);
                    Event::Status(st)
                }
                StreamEvent::Message(line) => Event::Log { dir: Dir::Rx, line },
                StreamEvent::Resynced { lost } => Event::Resynced { page, lost },
            };
            let _ = ev.send_blocking(out);
        });
        self.last_mpos = mpos.or(self.last_mpos);
        (self.last_wco, self.last_at, self.origin) = (wco, at, origin);
        r.map(|()| acked).map_err(|e| (acked, e))
    }

    /// The link died mid-job (USB brown-out: the CH340 board drops and comes back, often on a
    /// new COM number). Rescan until it is back, tell the UI where the job will resume and
    /// whether the board rebooted (coordinates lost → the user re-zeros), keep serving jog / pen /
    /// 设为原点 commands meanwhile, and continue on `ResumeJob`. `sheet_pending`: the drop came
    /// while waiting for a sheet change, which is asked again after the resume.
    fn recover(&mut self, job: &Job, i: usize, acked: usize, sheet_pending: bool, e: Error) {
        let page = job.first_page + i;
        self.link = None;
        self.emit(Event::Disconnected { reason: e.to_string(), page: Some(page), last_line: Some(acked) });
        let stopped = |a: &Self| a.emit(Event::JobEnded { outcome: JobOutcome::Stopped, page, line: acked });
        let Some(target) = self.target.clone() else { return stopped(self) };

        let deadline = Instant::now() + RECONNECT_FOR;
        let mut attempt = 0;
        let rebooted = loop {
            if self.ctl.cancel.load(Ordering::SeqCst) {
                return stopped(self);
            }
            match self.rx.recv_timeout(RECONNECT_EVERY) {
                Ok(Command::Stop | Command::Disconnect) => return stopped(self),
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    self.quit = true;
                    return stopped(self);
                }
                Ok(Command::SetProfile(p)) => self.profile = p,
                Ok(_) => self.emit(Event::Error("设备正在重新连接，请稍候".into())),
                Err(RecvTimeoutError::Timeout) => {}
            }
            attempt += 1;
            self.emit(Event::Reconnecting { attempt });
            match self.reopen(&target) {
                Ok(rebooted) => break rebooted,
                Err(_) if Instant::now() < deadline => {}
                Err(e) => {
                    let why = format!("设备断开后未能重新连接（{}）", describe(&e));
                    return self.emit(Event::JobEnded { outcome: JobOutcome::Failed(why), page, line: acked });
                }
            }
        };

        let lines: Vec<String> = job.pages[i].lines().filter_map(grbl::clean_line).collect();
        // The map indexes raw lines; it only holds if cleaning dropped none (true for `emit`).
        let map = match job.maps.get(i) {
            Some(m) if job.pages[i].lines().count() == lines.len() => m.as_slice(),
            _ => &[],
        };
        let start = resume_at(&lines, map, acked, self.last_at, &self.profile.pen_up_cmd());
        self.emit(Event::Recovered { page, line: start, rebooted });
        self.ctl.reset();
        loop {
            if self.ctl.cancel.load(Ordering::SeqCst) {
                return self.end_stopped(page, acked);
            }
            let r = match self.rx.recv_timeout(STATUS_EVERY) {
                Ok(Command::ResumeJob) => break,
                Ok(Command::Stop) => return self.end_stopped(page, acked),
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                    self.quit = true;
                    return stopped(self);
                }
                Ok(c @ (Command::Run(_) | Command::NextSheet | Command::Connect(_) | Command::Disconnect)) => {
                    self.emit(Event::Error(format!("请先继续或停止当前任务：{c:?} 已忽略")));
                    Ok(())
                }
                Ok(c) => self.handle(c),
                Err(RecvTimeoutError::Timeout) => self.link_mut().write_all(&[realtime::STATUS]).and_then(|()| self.drain()),
            };
            match r {
                Ok(()) => {}
                Err(e @ (Error::Io(_) | Error::Serial(_))) => return self.recover(job, i, acked, sheet_pending, e),
                Err(e) => self.emit(Event::Error(describe(&e))),
            }
        }
        self.ctl.reset();
        self.run_pages(job, i, (!sheet_pending).then_some(start));
    }

    /// Reopen `target` (a serial port that vanished falls back to auto-detect), let a rebooting
    /// board finish its banner, identify it, and report whether it rebooted: banner seen, or
    /// the head reads (0, 0) although the last report before the drop was elsewhere.
    fn reopen(&mut self, target: &Target) -> Result<bool> {
        let (link, port) = match (self.opener)(target) {
            Ok(l) => l,
            Err(e) => match target {
                Target::Serial { port: Some(_), baud } => (self.opener)(&Target::Serial { port: None, baud: *baud })?,
                _ => return Err(e),
            },
        };
        self.link = Some(link);
        let mut rebooted = false;
        let quiet_until = Instant::now() + BOOT_WAIT;
        while Instant::now() < quiet_until {
            if let Some(l) = self.link_mut().read_line()? {
                rebooted |= l.starts_with("Grbl ");
                self.report_line(l);
            }
        }
        let info = grbl::command(self.link_mut().as_mut(), "$I", COMMAND_TIMEOUT)?;
        rebooted |= info.iter().any(|l| l.starts_with("Grbl "));
        self.link_mut().write_all(&[realtime::STATUS])?;
        let until = Instant::now() + Duration::from_millis(500);
        let mut now_at = None;
        while now_at.is_none() && Instant::now() < until {
            if let Some(l) = self.link_mut().read_line()? {
                now_at = GrblStatus::parse(&l).and_then(|s| s.mpos);
            }
        }
        let near0 = |p: [f32; 3]| p[0].abs() < 0.01 && p[1].abs() < 0.01;
        if let (Some(now), Some(before)) = (now_at, self.last_mpos) {
            rebooted |= near0(now) && !near0(before);
        }
        // Kept power: the board finished what it had buffered, so where it stands now is exact.
        if !rebooted && let Some(now) = now_at {
            self.last_at = Some((now[0] - self.last_wco[0], now[1] - self.last_wco[1]));
        }
        self.emit(Event::Connected { port, info });
        Ok(rebooted)
    }

    /// `Ok(true)` on `NextSheet`, `Ok(false)` on stop. Keeps status polling alive meanwhile.
    fn wait_for_sheet(&mut self) -> Result<bool> {
        loop {
            if self.ctl.cancel.load(Ordering::SeqCst) {
                return Ok(false);
            }
            match self.rx.recv_timeout(STATUS_EVERY) {
                Ok(Command::NextSheet) => return Ok(true),
                Ok(Command::Stop | Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => return Ok(false),
                Ok(other) => self.emit(Event::Error(format!("busy (waiting for sheet): {other:?} ignored"))),
                Err(RecvTimeoutError::Timeout) => {
                    self.link_mut().write_all(&[realtime::STATUS])?;
                    self.drain()?;
                }
            }
        }
    }

    /// Send `?` (again every 100 ms) and return the first status report that passes `want`,
    /// or `None` after 500 ms. Other lines are reported as usual.
    fn poll_status(&mut self, want: impl Fn(&GrblStatus) -> bool) -> Result<Option<GrblStatus>> {
        let until = Instant::now() + Duration::from_millis(500);
        let mut ask = Instant::now();
        while Instant::now() < until {
            if Instant::now() >= ask {
                self.link_mut().write_all(&[realtime::STATUS])?;
                ask = Instant::now() + Duration::from_millis(100);
            }
            let Some(l) = self.link_mut().read_line()? else { continue };
            match GrblStatus::parse(&l) {
                Some(st) if want(&st) => {
                    self.emit(Event::Status(st.clone()));
                    return Ok(Some(st));
                }
                Some(st) => self.emit(Event::Status(st)),
                None => self.emit(Event::Log { dir: Dir::Rx, line: l }),
            }
        }
        Ok(None)
    }

    /// After a soft reset (which clears G92), make work = machine − `origin` again on X, Y and Z:
    /// `G92` names the work position the head stands at now. Without a known origin or a
    /// position report there is nothing to restore.
    fn restore_origin(&mut self, origin: Option<[f32; 3]>) -> Result<()> {
        let Some(o) = origin else { return Ok(()) };
        let Some(m) = self.poll_status(|st| machine_pos(st).is_some())?.as_ref().and_then(machine_pos) else { return Ok(()) };
        self.cmd(&restore_line(m, o))?;
        self.origin = Some(o);
        Ok(())
    }

    /// Pen up, then rapid back to the work origin (the zero set before the job).
    fn park(&mut self) -> Result<()> {
        self.cmd(&self.pen_line(Pen::Up))?;
        self.cmd(penkaku_core::profile::PARK)
    }

    /// Stop = feed hold (already sent by `stream`) → wait for the hold to settle → soft reset
    /// (flushes the planner without losing machine position, but clears the G92 work origin) →
    /// unlock → put the X/Y/Z origin back → pen up → back to origin.
    /// If the hold never settled, a reset mid-motion may have lost position, so the head stays put
    /// (pen up) rather than rapid to a wrong origin.
    fn end_stopped(&mut self, page: usize, line: usize) {
        // Taken before the reset: reports after it show the cleared offset.
        let origin = self.origin;
        let r = (|| -> Result<()> {
            let link = self.link_mut();
            link.write_all(&[realtime::FEED_HOLD])?;
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut settled = false;
            'settle: while Instant::now() < deadline {
                link.write_all(&[realtime::STATUS])?;
                let poll_until = Instant::now() + Duration::from_millis(200);
                while Instant::now() < poll_until {
                    match link.read_line()? {
                        Some(l) => {
                            if let Some(st) = GrblStatus::parse(&l)
                                && (st.state.starts_with("Hold:0") || st.state == "Idle")
                            {
                                settled = true;
                                break 'settle;
                            }
                        }
                        None => break,
                    }
                }
            }
            link.write_all(&[realtime::SOFT_RESET])?;
            // Swallow the reset banner and any stale replies.
            let quiet_until = Instant::now() + Duration::from_millis(300);
            while Instant::now() < quiet_until {
                if link.read_line()?.is_none() {
                    break;
                }
            }
            self.ctl.reset();
            let _ = self.cmd("$X"); // best effort; only needed if the reset raised an alarm
            // Before the pen moves: the pen heights are work Z, which the reset just shifted.
            self.restore_origin(origin)?;
            if settled { self.park() } else { self.cmd(&self.pen_line(Pen::Up)) }
        })();
        if let Err(e) = r {
            return self.fail(e, Some(page), Some(line));
        }
        self.emit(Event::JobEnded { outcome: JobOutcome::Stopped, page, line });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::grbl::fake::Fake;

    /// Lets the test inspect the fake after the actor took it. Each read costs `delay`, like a
    /// slow controller, so a test can act mid-job.
    struct Shared(Arc<Mutex<Fake>>, Duration);

    impl Link for Shared {
        fn write_all(&mut self, d: &[u8]) -> Result<()> {
            self.0.lock().unwrap().write_all(d)
        }
        fn read_line(&mut self) -> Result<Option<String>> {
            std::thread::sleep(self.1);
            self.0.lock().unwrap().read_line()
        }
    }

    fn start(fake: Fake) -> (DeviceHandle, async_channel::Receiver<Event>, Arc<Mutex<Fake>>) {
        start_slow(fake, Duration::from_millis(1))
    }

    fn start_slow(fake: Fake, delay: Duration) -> (DeviceHandle, async_channel::Receiver<Event>, Arc<Mutex<Fake>>) {
        let shared = Arc::new(Mutex::new(fake));
        let s2 = shared.clone();
        let opener: Opener =
            Box::new(move |_| Ok((Box::new(Shared(s2.clone(), delay)) as BoxLink, "FAKE".into())));
        let (h, ev, _join) = spawn(opener);
        h.send(Command::Connect(Target::Serial { port: None, baud: 115_200 }));
        (h, ev, shared)
    }

    /// Next event matching `f`, skipping status/log noise. Panics after 30 s (slow CI runners: macOS sleeps overshoot).
    fn wait_for(ev: &async_channel::Receiver<Event>, f: impl Fn(&Event) -> bool) -> Event {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            match ev.try_recv() {
                Ok(e) if f(&e) => return e,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        panic!("timed out waiting for event");
    }

    fn page(n: usize) -> String {
        (0..n).map(|i| format!("G1 X{i}.000 Y{i}.000 F3000\n")).collect()
    }

    #[test]
    fn connects_and_jogs() {
        let (h, ev, fake) = start(Fake::default());
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::Connected { .. })), Event::Connected { port, .. } if port == "FAKE"));
        h.send(Command::Jog { dx: 1.5, dy: -2.0, feed: 1000.0 });
        h.send(Command::Pen(Pen::Down));
        wait_for(&ev, |e| matches!(e, Event::Log { dir: Dir::Tx, line } if line.starts_with("G1G90 Z2")));
        // The Tx log comes before the fake board has read the line: wait for it to arrive.
        let deadline = Instant::now() + Duration::from_secs(30);
        while fake.lock().unwrap().lines.len() < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        let lines = fake.lock().unwrap().lines.clone();
        assert_eq!(lines, vec!["$I", "$J=G21G91X1.500Y-2.000F1000", "G1G90 Z2 F8000"]);
        h.send(Command::Shutdown);
    }

    /// A 自定义命令 is sent as one `Command::Send` per line; the board must see them in that order.
    #[test]
    fn custom_command_lines_send_in_order() {
        let (h, ev, fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        for line in ["G21", "G90", "G0 X10.000 Y10.000"] {
            h.send(Command::Send(line.into()));
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        while fake.lock().unwrap().lines.len() < 4 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(fake.lock().unwrap().lines, vec!["$I", "G21", "G90", "G0 X10.000 Y10.000"]);
        h.send(Command::Shutdown);
    }

    #[test]
    fn query_machine_parses_dollar_dollar() {
        // Grbl answers `$$` with one line per setting, then `ok`.
        let dollars = ["$110=12000.000", "$111=11000.000", "$130=300.000", "$131=280.000"].map(String::from).to_vec();
        let (h, ev, _fake) = start(Fake { respond: vec![("$$".into(), dollars)], ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::QueryMachine);
        match wait_for(&ev, |e| matches!(e, Event::Machine(_))) {
            Event::Machine(m) => {
                assert_eq!(m.max_feed(), Some(11000.0));
                assert_eq!(m.travel, Some((300.0, 280.0)));
            }
            _ => unreachable!(),
        }
        h.send(Command::Shutdown);
    }

    #[test]
    fn parses_named_esp32_settings() {
        let m = MachineSettings::parse(["$110=12000.000", "$X/StepsPerMm=80.000", "$Sta/SSID=home net", "ok", "$ bad=1"]);
        assert_eq!(m.raw, vec![(110, "12000.000".to_string())]);
        assert_eq!(m.all, vec![("110".into(), "12000.000".into()), ("X/StepsPerMm".into(), "80.000".into()), ("Sta/SSID".into(), "home net".into())]);
    }

    #[test]
    fn write_settings_sends_each_then_rereads() {
        let (h, ev, fake) = start(Fake { respond: vec![("$$".into(), vec!["$110=5000.000".into()])], ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::WriteSettings(vec![("110".into(), "5000".into()), ("X/StepsPerMm".into(), "80".into())]));
        match wait_for(&ev, |e| matches!(e, Event::Machine(_))) {
            Event::Machine(m) => assert_eq!(m.all, vec![("110".into(), "5000.000".into())]),
            _ => unreachable!(),
        }
        assert_eq!(fake.lock().unwrap().lines, ["$I", "$110=5000", "$X/StepsPerMm=80", "$$"]);
        h.send(Command::Shutdown);
    }

    #[test]
    fn write_settings_stops_at_an_error_but_still_rereads() {
        // Line 3 (the second write) answers error:20.
        let (h, ev, fake) = start(Fake { fail_on: Some(3), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::WriteSettings(["110", "111", "112"].map(|k| (k.to_string(), "1".to_string())).to_vec()));
        wait_for(&ev, |e| matches!(e, Event::Machine(_)));
        wait_for(&ev, |e| matches!(e, Event::Error(_)));
        assert_eq!(fake.lock().unwrap().lines, ["$I", "$110=1", "$111=1", "$$"]);
        h.send(Command::Shutdown);
    }

    #[test]
    fn two_page_job_waits_for_sheet() {
        let (h, ev, fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![page(5), page(3)], ..Default::default() }));
        assert_eq!(wait_for(&ev, |e| matches!(e, Event::AwaitingSheet { .. })), Event::AwaitingSheet { next: 1 });
        assert_eq!(fake.lock().unwrap().lines.len(), 1 + 5); // $I + page 0 only
        h.send(Command::NextSheet);
        let end = wait_for(&ev, |e| matches!(e, Event::JobEnded { .. }));
        assert_eq!(end, Event::JobEnded { outcome: JobOutcome::Done, page: 1, line: 0 });
        let f = fake.lock().unwrap();
        assert_eq!(f.lines.len(), 1 + 5 + 3 + 2); // + park: pen up, back to origin
        assert_eq!(&f.lines[f.lines.len() - 2..], ["G1G90 Z0 F8000", "G90G0 X0Y0"]);
        drop(f);
        h.send(Command::Shutdown);
    }

    #[test]
    fn two_colour_page_pauses_once_per_switch() {
        const RED: Rgb = [255, 0, 0];
        let (h, ev, fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        // Black run (already in the holder: no pause), red from line 4, black again from line 7.
        let pens = vec![vec![(0, BLACK), (4, RED), (7, BLACK)]];
        h.send(Command::Run(Job { pages: vec![page(10)], pens, ..Default::default() }));
        let pause = wait_for(&ev, |e| matches!(e, Event::AwaitingPen { .. }));
        assert_eq!(pause, Event::AwaitingPen { page: 0, colour: RED, name: "红色".into() });
        {
            let f = fake.lock().unwrap();
            // $I, lines 0..4, then the planner sync before the prompt.
            assert_eq!(f.lines.len(), 1 + 4 + 1);
            assert_eq!(f.lines.last().map(String::as_str), Some("G4 P0"));
        }
        h.send(Command::NextSheet);
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::AwaitingPen { .. })), Event::AwaitingPen { colour: BLACK, .. }));
        h.send(Command::NextSheet);
        assert_eq!(wait_for(&ev, |e| matches!(e, Event::JobEnded { .. })), Event::JobEnded { outcome: JobOutcome::Done, page: 0, line: 0 });
        let f = fake.lock().unwrap();
        let body: Vec<&String> = f.lines.iter().filter(|l| l.starts_with("G1 X")).collect();
        assert_eq!(body.len(), 10, "every line sent once");
        assert_eq!(f.lines.iter().filter(|l| *l == "G4 P0").count(), 2);
        drop(f);
        h.send(Command::Shutdown);
    }

    #[test]
    fn stop_holds_resets_and_lifts_pen() {
        let (h, ev, fake) = start(Fake { status: "<Hold:0|MPos:0,0,0>".into(), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![page(5), page(5)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::AwaitingSheet { .. }));
        h.stop();
        let end = wait_for(&ev, |e| matches!(e, Event::JobEnded { .. }));
        assert_eq!(end, Event::JobEnded { outcome: JobOutcome::Stopped, page: 1, line: 0 });
        let f = fake.lock().unwrap();
        assert!(f.realtime.contains(&realtime::FEED_HOLD) && f.realtime.contains(&realtime::SOFT_RESET));
        // Hold settled (Hold:0), so after the reset the pen lifts and the head parks at the origin.
        assert_eq!(&f.lines[f.lines.len() - 2..], ["G1G90 Z0 F8000", "G90G0 X0Y0"]);
        // The board never reported a work offset: nothing to put back.
        assert!(!f.lines.iter().any(|l| l.starts_with("G92")));
        drop(f);
        h.send(Command::Shutdown);
    }

    /// 设为原点 records the work offset on X, Y and Z. A real Grbl clears G92 on the stop's soft
    /// reset, so before the pen moves the actor puts all three back; otherwise the pen heights
    /// (work Z) and the park would be measured from machine zero.
    #[test]
    fn stop_restores_the_xyz_origin_after_the_reset() {
        // After `G92 X0 Y0` the board reports work zero at machine (10, 20) with Z offset −0.5.
        let (h, ev, fake) = start(Fake { status: "<Idle|MPos:10.000,20.000,1.500|WCO:10.000,20.000,-0.500>".into(), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Zero);
        h.send(Command::Send("G4 P0".into())); // the actor is past Zero once this goes out
        wait_for(&ev, |e| matches!(e, Event::Log { dir: Dir::Tx, line } if line == "G4 P0"));
        // Mid-job reports carry no WCO; after the reset the head holds at machine (13, 25, 2).
        fake.lock().unwrap().status = "<Hold:0|MPos:13.000,25.000,2.000>".into();
        h.send(Command::Run(Job { pages: vec![page(5), page(5)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::AwaitingSheet { .. }));
        h.stop();
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::JobEnded { .. })), Event::JobEnded { outcome: JobOutcome::Stopped, .. }));
        let f = fake.lock().unwrap();
        assert!(f.lines.contains(&"G92 X0 Y0".to_string()));
        assert_eq!(&f.lines[f.lines.len() - 4..], ["$X", "G92 X3.000 Y5.000 Z2.500", "G1G90 Z0 F8000", "G90G0 X0Y0"]);
        drop(f);
        h.send(Command::Shutdown);
    }

    /// 设为原点, then jog away: the job must first lift the pen and travel to the remembered
    /// origin, so writing never starts from wherever the pen was jogged to.
    #[test]
    fn job_after_jog_travels_to_the_remembered_origin_first() {
        let (h, ev, fake) = start(Fake { status: "<Idle|MPos:10.000,20.000,0.000|WCO:10.000,20.000,0.000>".into(), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Zero);
        h.send(Command::Jog { dx: 5.0, dy: -3.0, feed: 1000.0 });
        h.send(Command::Run(Job { pages: vec![page(3)], ..Default::default() }));
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::JobEnded { .. })), Event::JobEnded { outcome: JobOutcome::Done, .. }));
        let f = fake.lock().unwrap();
        let jog = f.lines.iter().position(|l| l.starts_with("$J=")).expect("jog sent");
        assert_eq!(&f.lines[jog + 1..jog + 4], ["G1G90 Z0 F8000", "G90G0 X0Y0", "G1 X0.000 Y0.000 F3000"]);
        drop(f);
        h.send(Command::Shutdown);
    }

    /// Without 设为原点 in this session the job starts as before, with its own first line.
    #[test]
    fn job_without_an_origin_starts_with_its_first_line() {
        let (h, ev, fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Jog { dx: 5.0, dy: -3.0, feed: 1000.0 });
        h.send(Command::Run(Job { pages: vec![page(3)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::JobEnded { .. }));
        assert_eq!(fake.lock().unwrap().lines[2], "G1 X0.000 Y0.000 F3000");
        h.send(Command::Shutdown);
    }

    #[test]
    fn restore_line_names_the_heads_work_position() {
        assert_eq!(restore_line([13.0, 25.0, 2.0], [10.0, 20.0, -0.5]), "G92 X3.000 Y5.000 Z2.500");
        // `$10` set to report WPos: machine = WPos + WCO.
        let st = GrblStatus::parse("<Idle|WPos:3.000,5.000,2.500|WCO:10.000,20.000,-0.500>").unwrap();
        assert_eq!(machine_pos(&st), Some([13.0, 25.0, 2.0]));
        assert_eq!(machine_pos(&GrblStatus::parse("<Idle|WPos:3,5,2>").unwrap()), None);
    }

    #[test]
    fn usb_drop_reports_last_line_and_disconnects() {
        // $I is line 1; the link dies once 1 + 40 lines have been written.
        let (h, ev, _fake) = start(Fake { drop_after: Some(41), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![page(200)], ..Default::default() }));
        match wait_for(&ev, |e| matches!(e, Event::Disconnected { .. })) {
            Event::Disconnected { page, last_line, .. } => {
                assert_eq!(page, Some(0));
                assert!(last_line.is_some_and(|l| l < 40), "last_line {last_line:?}");
            }
            _ => unreachable!(),
        }
        // Actor is still alive, rescanning, and refuses motion until the link is back.
        h.send(Command::Zero);
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::Error(_))), Event::Error(m) if m == "设备正在重新连接，请稍候"));
        h.send(Command::Shutdown);
    }

    #[test]
    fn pause_mid_job_holds_until_resume() {
        let (h, ev, fake) = start_slow(Fake::default(), Duration::from_millis(3));
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![page(100)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::Progress { done: 1, .. }));
        h.pause();
        std::thread::sleep(Duration::from_millis(200));
        let sent_paused = fake.lock().unwrap().lines.len();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(fake.lock().unwrap().lines.len(), sent_paused, "lines sent while paused");
        h.resume();
        wait_for(&ev, |e| matches!(e, Event::JobEnded { outcome: JobOutcome::Done, .. }));
        h.send(Command::Shutdown);
        let f = fake.lock().unwrap();
        assert_eq!(f.lines.len(), 1 + 100 + 2); // + park
        let rt: Vec<u8> = f.realtime.iter().copied().filter(|b| *b != realtime::STATUS).collect();
        assert_eq!(rt, vec![realtime::FEED_HOLD, realtime::CYCLE_START]);
    }

    /// `n` strokes the way `gcode::emit` writes them: pen-up, travel, pen-down, two moves.
    fn stroke_page(n: usize) -> String {
        let mut s = String::from("G1G90 Z0 F8000\n");
        for i in 0..n {
            s += &format!("G0 X{i}.000 Y0.000\nG1G90 Z2 F8000\nG1 X{i}.000 Y1.000 F3000\nG1 X{i}.000 Y2.000 F3000\nG1G90 Z0 F8000\n");
        }
        s
    }

    fn lines_of(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    #[test]
    fn resume_point_backs_up_to_a_pen_up() {
        let l = lines_of(&stroke_page(20)); // 1 + 5 per stroke
        let up = "G1G90 Z0";
        assert_eq!(resume_point(&l, 0, up), 0);
        assert_eq!(resume_point(&l, 10, up), 0, "within the planner depth of the start");
        // acked 60 → surely drawn up to index 43; pen-ups sit at 0, 5, 10, …, 40, 45.
        assert_eq!(resume_point(&l, 60, up), 40);
        assert!(l[40].starts_with(up));
        assert_eq!(resume_point(&l, 10_000, up), l.len() - 1);
        // Custom pen commands are matched verbatim.
        let custom: Vec<String> = ["M3 S0", "G0 X1", "M3 S90", "G1 X2", "M3 S0", "G0 X3", "M3 S90", "G1 X4"].map(String::from).to_vec();
        assert_eq!(resume_point(&custom, 4 + PLANNER_DEPTH + 1, "M3 S0"), 4);
    }

    /// Map of `stroke_page`: stroke `k`'s `G0` is line `1 + 5k`.
    fn stroke_map(n: usize) -> Vec<usize> {
        (0..n).map(|k| 1 + 5 * k).collect()
    }

    #[test]
    fn resume_at_picks_the_stroke_under_the_head() {
        let l = lines_of(&stroke_page(20));
        let (m, up) = (stroke_map(20), "G1G90 Z0");
        // acked 60: the head is somewhere on lines 43..68 → strokes 8..13.
        assert_eq!(resume_at(&l, &m, 60, Some((10.0, 1.5)), up), 50, "mid stroke 10 → its pen-up");
        assert!(l[50].starts_with(up) && l[51].starts_with("G0 X10.000"));
        assert_eq!(resume_at(&l, &m, 60, Some((10.0, 2.0)), up), 55, "at stroke 10's end → stroke 11");
        assert_eq!(resume_at(&l, &m, 60, Some((10.5, 1.0)), up), 55, "travelling into stroke 11");
        // Far from every candidate (wrong offset, other page …) → conservative fallback.
        assert_eq!(resume_at(&l, &m, 60, Some((100.0, 100.0)), up), resume_point(&l, 60, up));
        assert_eq!(resume_at(&l, &m, 60, None, up), resume_point(&l, 60, up));
        assert_eq!(resume_at(&l, &[], 60, Some((10.0, 1.5)), up), resume_point(&l, 60, up));
        // A position outside the acked window never skips ahead to it.
        assert_eq!(resume_at(&l, &m, 60, Some((19.0, 1.5)), up), resume_point(&l, 60, up));
    }

    #[test]
    fn resume_at_prefers_the_earlier_of_crossing_strokes() {
        // Stroke 0 runs (0,0)→(4,0); stroke 1 crosses it at (2,0) going (2,-2)→(2,2).
        let body = "G1G90 Z0 F8000\nG0 X0.000 Y0.000\nG1G90 Z2 F8000\nG1 X4.000 Y0.000 F3000\nG1G90 Z0 F8000\n\
                    G0 X2.000 Y-2.000\nG1G90 Z2 F8000\nG1 X2.000 Y2.000 F3000\nG1G90 Z0 F8000\n";
        let l = lines_of(body);
        assert_eq!(resume_at(&l, &[1, 5], 8, Some((2.0, 0.0)), "G1G90 Z0"), 0, "stroke 0 may be unfinished");
    }

    #[test]
    fn usb_drop_resumes_at_the_interrupted_stroke() {
        for reboot in [true, false] {
            let body = stroke_page(40); // 201 lines
            // The head reports mid stroke 15 (lines 76..81); the link dies after 1 + 80 lines.
            let status = "<Run|MPos:15.000,1.500,0.000>";
            let (h, ev, fake) = start_slow(Fake { drop_after: Some(81), status: status.into(), ..Default::default() }, Duration::from_millis(15));
            wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
            h.send(Command::Run(Job { pages: vec![body.clone()], maps: vec![stroke_map(40)], ..Default::default() }));
            wait_for(&ev, |e| matches!(e, Event::Disconnected { .. }));
            {
                let mut f = fake.lock().unwrap();
                f.drop_after = None;
                if reboot {
                    f.replies.push_back("Grbl 1.3a ['$' for help]".into());
                }
            }
            let Event::Recovered { line, rebooted, .. } = wait_for(&ev, |e| matches!(e, Event::Recovered { .. })) else { unreachable!() };
            assert_eq!((line, rebooted), (75, reboot));
            let sent_before = fake.lock().unwrap().lines.len();
            h.send(Command::ResumeJob);
            wait_for(&ev, |e| matches!(e, Event::JobEnded { outcome: JobOutcome::Done, .. }));
            h.send(Command::Shutdown);
            let f = fake.lock().unwrap();
            // Pen up, travel to stroke 15, then the identical tail; nothing before it again.
            let want: Vec<String> = std::iter::once("G90".to_string()).chain(lines_of(&body)[75..].iter().cloned()).collect();
            assert_eq!(&f.lines[sent_before..sent_before + want.len()], &want[..]);
            assert_eq!(f.lines[sent_before + 2], "G0 X15.000 Y0.000");
        }
    }

    #[test]
    fn usb_drop_reconnects_and_resumes() {
        let body = stroke_page(40); // 201 lines
        // $I is line 1; the link dies once 1 + 80 lines have been written.
        let (h, ev, fake) = start(Fake { drop_after: Some(81), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![body.clone()], ..Default::default() }));
        let Event::Disconnected { page: Some(0), last_line: Some(acked), .. } = wait_for(&ev, |e| matches!(e, Event::Disconnected { .. })) else {
            panic!("expected a mid-job drop")
        };
        // Replug: the board rebooted and prints its banner.
        {
            let mut f = fake.lock().unwrap();
            f.drop_after = None;
            f.replies.push_back("Grbl 1.3a ['$' for help]".into());
        }
        let Event::Recovered { page: 0, line, rebooted } = wait_for(&ev, |e| matches!(e, Event::Recovered { .. })) else { unreachable!() };
        assert!(rebooted);
        assert_eq!(line, resume_point(&lines_of(&body), acked, "G1G90 Z0"));
        // The user jogs back and zeros while the job waits; then continues.
        h.send(Command::Zero);
        wait_for(&ev, |e| matches!(e, Event::Log { dir: Dir::Tx, line } if line == "G92 X0 Y0"));
        let sent_before = fake.lock().unwrap().lines.len();
        h.send(Command::ResumeJob);
        let end = wait_for(&ev, |e| matches!(e, Event::JobEnded { .. }));
        assert!(matches!(end, Event::JobEnded { outcome: JobOutcome::Done, page: 0, .. }), "{end:?}");
        h.send(Command::Shutdown);
        let f = fake.lock().unwrap();
        let resumed = &f.lines[sent_before..];
        let want: Vec<String> = std::iter::once("G90".to_string()).chain(lines_of(&body)[line..].iter().cloned()).collect();
        assert_eq!(&resumed[..want.len()], &want[..]);
    }

    #[test]
    fn usb_glitch_without_reboot_keeps_coordinates() {
        let status = "<Run|MPos:5.000,7.000,0.000>";
        let (h, ev, fake) = start_slow(Fake { drop_after: Some(60), status: status.into(), ..Default::default() }, Duration::from_millis(2));
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![stroke_page(40)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::Disconnected { .. }));
        fake.lock().unwrap().drop_after = None; // replugged; the board kept running (no banner)
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::Recovered { .. })), Event::Recovered { rebooted: false, .. }));
        // Same position after reconnecting, but a board that reads (0, 0) would count as rebooted.
        h.send(Command::ResumeJob);
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::JobEnded { .. })), Event::JobEnded { outcome: JobOutcome::Done, .. }));
        h.send(Command::Shutdown);
    }

    #[test]
    fn stop_while_reconnecting_ends_job() {
        let (h, ev, _fake) = start(Fake { drop_after: Some(20), ..Default::default() });
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![stroke_page(40)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::Disconnected { .. }));
        h.stop();
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::JobEnded { .. })), Event::JobEnded { outcome: JobOutcome::Stopped, .. }));
        h.send(Command::Shutdown);
    }

    #[test]
    fn first_page_offsets_events() {
        let (h, ev, _fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.send(Command::Run(Job { pages: vec![page(2), page(2)], first_page: 3, ..Default::default() }));
        assert!(matches!(wait_for(&ev, |e| matches!(e, Event::Progress { .. })), Event::Progress { page: 3, pages: 5, .. }));
        assert_eq!(wait_for(&ev, |e| matches!(e, Event::AwaitingSheet { .. })), Event::AwaitingSheet { next: 4 });
        h.send(Command::NextSheet);
        let end = wait_for(&ev, |e| matches!(e, Event::JobEnded { .. }));
        assert_eq!(end, Event::JobEnded { outcome: JobOutcome::Done, page: 4, line: 0 });
        h.send(Command::Shutdown);
    }

    #[test]
    fn finished_page_parks_at_the_origin() {
        use penkaku_core::profile::{AxisMap, DeviceProfile};
        for axis_map in [AxisMap::default(), AxisMap { swap_xy: true, invert_x: false, invert_y: true }] {
            let (h, ev, fake) = start(Fake::default());
            wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
            h.send(Command::SetProfile(DeviceProfile { axis_map, ..Default::default() }));
            h.send(Command::Run(Job { pages: vec![page(2)], ..Default::default() }));
            wait_for(&ev, |e| matches!(e, Event::JobEnded { outcome: JobOutcome::Done, .. }));
            h.send(Command::Shutdown);
            let f = fake.lock().unwrap();
            assert_eq!(f.lines.last().unwrap().as_str(), "G90G0 X0Y0", "{axis_map:?}");
        }
    }

    #[test]
    fn stale_pause_does_not_hold_next_job() {
        let (h, ev, _fake) = start(Fake::default());
        wait_for(&ev, |e| matches!(e, Event::Connected { .. }));
        h.pause(); // while idle: `!` queued, never sent
        h.send(Command::Run(Job { pages: vec![page(3)], ..Default::default() }));
        wait_for(&ev, |e| matches!(e, Event::JobEnded { outcome: JobOutcome::Done, .. }));
        h.send(Command::Shutdown);
    }
}
