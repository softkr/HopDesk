//! The AI co-worker in an RDP session: the overlay on the window, the agent on the session's
//! runtime, and the screen and input they share.

use core::time::Duration;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, bail};
use ironrdp_client::rdp::{RdpInputEvent, RdpInputSender};
use ironrdp_viewer::app::{App, OverlayPainter};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::EventLoopProxy;
use winit::keyboard::{Key, NamedKey};

use super::SessionEvent;
use super::agent_input::AgentDriver;
use super::canvas::Text;
use super::overlay::{Hit, Overlay};
use crate::agent::action::{Action, Point};
use crate::agent::capture::Pixels;
use crate::agent::{self, Command, Event, Options, Remote, State, provider};

/// Redraws a second while the overlay moves on its own: as many as the display shows, within
/// these limits (60 when the display does not say).
const MIN_FRAME_RATE: u32 = 60;
const MAX_FRAME_RATE: u32 = 120;

/// Time between redraws on a display refreshing `millihertz` times in 1000 seconds, in
/// microseconds.
fn frame_micros(millihertz: Option<u32>) -> u64 {
    let rate = millihertz.map_or(MIN_FRAME_RATE, |millihertz| (millihertz + 500) / 1000);
    1_000_000 / u64::from(rate.clamp(MIN_FRAME_RATE, MAX_FRAME_RATE))
}
/// Bubble lines per wheel notch, and trackpad points per line.
const LINES_PER_NOTCH: f32 = 3.0;
const PIXELS_PER_LINE: f32 = 20.0;
/// A press on the character: where it began, the character's corner then, and whether the
/// pointer has moved far enough to be a drag.
type Drag = ((f32, f32), (f32, f32), bool);

/// How far the pointer moves (physical pixels) before pressing the character drags it.
const DRAG_THRESHOLD: f32 = 4.0;
/// Fast-path input events per message, within the PDU header's count.
const EVENTS_PER_MESSAGE: usize = 15;
/// How long AI input waits for room in the session's input queue.
const INPUT_QUEUE_WAIT: Duration = Duration::from_secs(2);
const INPUT_QUEUE_POLL: Duration = Duration::from_millis(10);

/// The assistant's half of the session window.
pub(super) struct Assistant {
    overlay: Rc<RefCell<Overlay>>,
    commands: mpsc::UnboundedSender<Command>,
    /// Set when the person uses the session while the AI works.
    taken_over: Arc<AtomicBool>,
    /// Set while the overlay moves on its own.
    animating: Arc<AtomicBool>,
    /// Microseconds between those redraws, by the refresh rate of the window's display.
    frame_time: Arc<AtomicU64>,
    /// Screen updates received, for the agent to see when the screen settles.
    frames: Arc<AtomicU64>,
    /// Last pointer position over the window, in physical pixels.
    cursor: (f32, f32),
    /// The release of a click the overlay took.
    swallow_release: bool,
    /// The character is pressed: where the press began, the character's corner then, and
    /// whether it has moved far enough to be a drag.
    drag: Option<Drag>,
    /// The input method composes text (macOS sends typed text as commits then).
    ime_active: bool,
    /// Wheel movement over the bubble not yet amounting to a line.
    wheel: f32,
    /// The person's last pointer move over the session, kept from it while the AI has the
    /// pointer; sent before their next press or wheel turn there, so it lands where they are.
    held_move: Option<WindowEvent>,
    /// `held_move` is due now, ahead of the event being handled.
    release_move: bool,
}

/// While the AI works, or waits to go on, the remote pointer is where it put it: the person's
/// mere pointer moves would drag it away (the session has a single pointer), and a click the AI
/// gives no position would then land where the person's mouse is.
fn holds_pointer(state: State) -> bool {
    matches!(state, State::Thinking | State::Acting | State::Approval)
}

/// Starts the assistant when it is turned on in the settings and an API key is stored; `None`
/// leaves the session without one.
pub(super) fn start(
    runtime: &tokio::runtime::Handle,
    proxy: EventLoopProxy<SessionEvent>,
    input: RdpInputSender,
) -> Option<(Assistant, OverlayPainter)> {
    let settings = crate::profile::ProfileStore::load().map(|store| store.ai().clone()).unwrap_or_default();
    if !settings.enabled {
        info!("AI assistant is off (HopDesk settings)");
        return None;
    }
    let key = match crate::secret_store::get(settings.kind.key_account()) {
        Ok(Some(key)) if !key.trim().is_empty() => key.trim().to_owned(),
        // A compatible server may run without a key.
        Ok(_) if !settings.kind.needs_key() => String::new(),
        Ok(_) => {
            warn!(provider = ?settings.kind, "AI assistant is on but no API key is stored; the session runs without it");
            return None;
        }
        Err(error) => {
            warn!(error = %format!("{error:#}"), "AI API key unavailable");
            return None;
        }
    };
    let provider = match provider::build(&settings, key) {
        Ok(provider) => provider,
        Err(error) => {
            warn!(error = %format!("{error:#}"), "AI assistant unavailable");
            return None;
        }
    };
    let text = Text::load();
    if text.is_none() {
        warn!("No UI font found; the assistant shows no text");
    }
    let overlay = Rc::new(RefCell::new(Overlay::new(text, &provider::destination(&settings))));
    let painter = {
        let overlay = Rc::clone(&overlay);
        let started = std::time::Instant::now();
        Box::new(move |pixels: &mut [u32], width: usize, height: usize| {
            let mut overlay = overlay.borrow_mut();
            overlay.set_time(started.elapsed().as_secs_f32());
            overlay.paint(pixels, width, height);
        }) as OverlayPainter
    };
    // While the overlay moves on its own (thinking, acting), the window is redrawn in step.
    let animating = Arc::new(AtomicBool::new(false));
    let frame_time = Arc::new(AtomicU64::new(frame_micros(None)));
    {
        let (animating, frame_time, proxy) = (Arc::clone(&animating), Arc::clone(&frame_time), proxy.clone());
        runtime.spawn(async move {
            let mut next = tokio::time::Instant::now();
            loop {
                // The display may change while the session runs; a late frame is not made up for.
                next = (next + Duration::from_micros(frame_time.load(Ordering::Relaxed))).max(tokio::time::Instant::now());
                tokio::time::sleep_until(next).await;
                if animating.load(Ordering::Relaxed)
                    && proxy.send_event(SessionEvent::Tick).is_err()
                {
                    break;
                }
            }
        });
    }
    let (commands, receiver) = mpsc::unbounded_channel();
    let taken_over = Arc::new(AtomicBool::new(false));
    let frames = Arc::new(AtomicU64::new(0));
    let remote = RdpRemote {
        proxy: proxy.clone(),
        input,
        driver: AgentDriver::new(),
        frames: Arc::clone(&frames),
    };
    let events = Mutex::new(proxy);
    let emit = move |event: Event| {
        let proxy = events.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = proxy.send_event(SessionEvent::Agent(event));
    };
    // "자동 실행" runs the actions at once, without asking first.
    let options = Options {
        approve: !settings.auto_approve,
        coordinates: provider::coordinates(&settings),
    };
    runtime.spawn(agent::run(provider, remote, receiver, Arc::clone(&taken_over), emit, options));
    info!(provider = ?settings.kind, model = %settings.model, "AI assistant ready");
    let assistant = Assistant {
        overlay,
        commands,
        taken_over,
        animating,
        frame_time,
        frames,
        cursor: (0.0, 0.0),
        swallow_release: false,
        drag: None,
        ime_active: false,
        wheel: 0.0,
        held_move: None,
        release_move: false,
    };
    Some((assistant, painter))
}

impl Assistant {
    /// Handles a window event meant for the overlay; `true` keeps it from the session.
    pub(super) fn window_event(&mut self, app: &App, event: &WindowEvent) -> bool {
        let focused = self.overlay.borrow().focused();
        let consumed = match event {
            WindowEvent::CursorMoved { position, .. } => {
                #[expect(clippy::cast_possible_truncation, reason = "window coordinates")]
                let cursor = (position.x as f32, position.y as f32);
                self.cursor = cursor;
                self.hover(app);
                if self.drag_to(cursor) {
                    true
                } else if self.overlay.borrow().hit(cursor.0, cursor.1).is_some() {
                    // Over the assistant: the session underneath does not see the pointer.
                    // Nothing changed on screen (`hover` redraws for the character).
                    return true;
                } else if holds_pointer(self.overlay.borrow().state()) {
                    self.held_move = Some(event.clone());
                    return true;
                } else {
                    self.held_move = None;
                    false
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.cursor = (f32::NEG_INFINITY, f32::NEG_INFINITY);
                self.hover(app);
                false
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => {
                let hit = self.overlay.borrow().hit(self.cursor.0, self.cursor.1);
                if hit == Some(Hit::Avatar) {
                    self.swallow_release = true;
                    self.drag = Some((self.cursor, self.overlay.borrow().corner(), false));
                    true
                } else if let Some(hit) = hit {
                    self.swallow_release = true;
                    self.click(app, hit);
                    true
                } else {
                    if focused {
                        self.set_focus(app, false);
                    }
                    self.person_acted();
                    self.release_move = true;
                    false
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            } if self.swallow_release => {
                self.swallow_release = false;
                // A press on the character that did not move is a click: show or hide the bubble.
                if let Some((_, _, false)) = self.drag.take() {
                    self.overlay.borrow_mut().toggle();
                }
                true
            }
            WindowEvent::MouseWheel { delta, .. } if self.overlay.borrow().hit(self.cursor.0, self.cursor.1) == Some(Hit::Panel) => {
                self.scroll_bubble(*delta);
                true
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                ..
            }
            | WindowEvent::MouseWheel { .. } => {
                self.person_acted();
                self.release_move = true;
                false
            }
            WindowEvent::KeyboardInput { event, .. } if focused => {
                self.key(app, event);
                true
            }
            WindowEvent::ThemeChanged(theme) => {
                self.overlay
                    .borrow_mut()
                    .set_dark(*theme == winit::window::Theme::Dark);
                false
            }
            WindowEvent::ModifiersChanged(_) if focused => true,
            WindowEvent::Ime(ime) => {
                self.ime(ime);
                focused
            }
            // Esc always reaches the assistant while it works or waits: stop, or decline.
            WindowEvent::KeyboardInput { event, .. }
                if event.logical_key == Key::Named(NamedKey::Escape)
                    && self.overlay.borrow().state() != State::Idle =>
            {
                if event.state == ElementState::Pressed {
                    self.escape();
                }
                true
            }
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    self.person_acted();
                }
                false
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                #[expect(clippy::cast_possible_truncation, reason = "a display scale")]
                self.overlay.borrow_mut().set_scale(*scale_factor as f32);
                false
            }
            _ => false,
        };
        if consumed {
            self.sync_animation();
            redraw(app);
        }
        consumed
    }

    /// The person's held pointer move, when it must reach the session before the event just
    /// handled.
    pub(super) fn released_move(&mut self) -> Option<WindowEvent> {
        if !core::mem::take(&mut self.release_move) {
            return None;
        }
        self.held_move.take()
    }

    /// Scrolls the conversation in the bubble: up shows older lines.
    fn scroll_bubble(&mut self, delta: MouseScrollDelta) {
        let mut overlay = self.overlay.borrow_mut();
        self.wheel += match delta {
            MouseScrollDelta::LineDelta(_, y) => y * LINES_PER_NOTCH,
            #[expect(clippy::cast_possible_truncation, reason = "a scroll distance")]
            MouseScrollDelta::PixelDelta(position) => position.y as f32 / (PIXELS_PER_LINE * overlay.scale()),
        };
        let whole = self.wheel.trunc();
        self.wheel -= whole;
        #[expect(clippy::cast_possible_truncation, reason = "a few lines")]
        overlay.scroll_by(whole as i32);
    }

    /// Lets the character respond to the pointer coming over it or leaving it.
    fn hover(&self, app: &App) {
        let over = self.overlay.borrow().hit(self.cursor.0, self.cursor.1) == Some(Hit::Avatar);
        if self.overlay.borrow_mut().set_hovered(over || self.drag.is_some()) {
            self.sync_animation();
            redraw(app);
        }
    }

    /// Moves the character while it is dragged; `true` keeps the pointer move from the session.
    fn drag_to(&mut self, cursor: (f32, f32)) -> bool {
        let Some((start, corner, moved)) = &mut self.drag else { return false };
        let (dx, dy) = (cursor.0 - start.0, cursor.1 - start.1);
        *moved |= dx.hypot(dy) >= DRAG_THRESHOLD;
        if *moved {
            let mut overlay = self.overlay.borrow_mut();
            let scale = overlay.scale();
            // The corner is measured from the right and bottom: moving right shrinks it.
            overlay.set_corner((corner.0 - dx / scale, corner.1 - dy / scale));
        }
        true
    }

    /// Counts a screen update from the session.
    pub(super) fn frame_arrived(&self) {
        self.frames.fetch_add(1, Ordering::Relaxed);
    }

    /// Keeps the overlay in step with the session after its output was handled.
    pub(super) fn after_output(&self, app: &App) {
        let mut overlay = self.overlay.borrow_mut();
        if let Some((_, size)) = app.frame() {
            overlay.set_session(size);
        }
        if let Some(window) = app.window() {
            #[expect(clippy::cast_possible_truncation, reason = "a display scale")]
            overlay.set_scale(window.scale_factor() as f32);
            overlay.set_dark(window.theme() == Some(winit::window::Theme::Dark));
            let refresh = window.current_monitor().and_then(|monitor| monitor.refresh_rate_millihertz());
            self.frame_time.store(frame_micros(refresh), Ordering::Relaxed);
        }
    }

    pub(super) fn agent_event(&mut self, app: &App, event: Event) {
        let mut answer = false;
        {
            let mut overlay = self.overlay.borrow_mut();
            match event {
                Event::State(state) => {
                    overlay.set_state(state);
                    answer = state == State::TakenOver;
                }
                Event::Say(text) => overlay.say(text),
                Event::Notice(text) => overlay.notice(text),
                Event::Proposal(proposal) => {
                    overlay.propose(proposal);
                    answer = true;
                }
                Event::Pointer { at, pressed } => overlay.set_pointer(at, pressed),
            }
        }
        self.sync_animation();
        // The person is asked: the keyboard goes to the assistant, so Return and Esc answer.
        if answer {
            self.set_focus(app, true);
        }
        redraw(app);
    }

    /// A frame of the overlay's own motion.
    pub(super) fn tick(&self, app: &App) {
        redraw(app);
        self.sync_animation();
    }

    /// Esc: stops the AI while it works, declines what it proposes.
    fn escape(&self) {
        let command = match self.overlay.borrow().state() {
            State::Approval => Command::Decline,
            _ => Command::Stop,
        };
        let _ = self.commands.send(command);
    }

    fn send_input(&self) {
        if let Some(text) = self.overlay.borrow_mut().take_input() {
            let _ = self.commands.send(Command::Say(text));
        }
    }

    /// The person used the session: while the AI works, that takes the screen back.
    fn person_acted(&self) {
        if matches!(self.overlay.borrow().state(), State::Thinking | State::Acting) {
            self.taken_over.store(true, Ordering::Relaxed);
        }
    }

    /// Keeps the redraw ticks in step with whether the overlay moves on its own.
    fn sync_animation(&self) {
        self.animating
            .store(self.overlay.borrow().animating(), Ordering::Relaxed);
    }

    fn click(&mut self, app: &App, hit: Hit) {
        let command = match hit {
            // Handled as a press and release, since pressing it also starts a drag.
            Hit::Avatar => None,
            Hit::Input => {
                self.set_focus(app, true);
                None
            }
            Hit::Send => {
                self.send_input();
                None
            }
            Hit::Approve => Some(Command::Approve),
            Hit::Decline => Some(Command::Decline),
            Hit::Stop => Some(Command::Stop),
            Hit::Panel => None,
        };
        if let Some(command) = command {
            let _ = self.commands.send(command);
        }
    }

    fn set_focus(&mut self, app: &App, focused: bool) {
        self.overlay.borrow_mut().set_focused(focused);
        if let Some(window) = app.window() {
            window.set_ime_allowed(focused);
        }
        if !focused {
            self.ime_active = false;
        }
        redraw(app);
    }

    fn key(&mut self, app: &App, event: &KeyEvent) {
        if event.state != ElementState::Pressed {
            return;
        }
        let state = self.overlay.borrow().state();
        let mut overlay = self.overlay.borrow_mut();
        match &event.logical_key {
            // With nothing typed, Return answers what the assistant asks.
            Key::Named(NamedKey::Enter)
                if overlay.input_is_empty()
                    && matches!(state, State::Approval | State::TakenOver) =>
            {
                let _ = self.commands.send(Command::Approve);
            }
            Key::Named(NamedKey::Enter) => {
                drop(overlay);
                self.send_input();
            }
            Key::Named(NamedKey::Escape) if state != State::Idle => {
                drop(overlay);
                self.escape();
            }
            Key::Named(NamedKey::Escape) => {
                drop(overlay);
                self.set_focus(app, false);
            }
            Key::Named(NamedKey::Backspace) => overlay.backspace(),
            _ => {
                // With an input method on macOS, typed text arrives as commits instead.
                let commits = self.ime_active && cfg!(target_os = "macos");
                if let (Some(text), false) = (&event.text, commits) {
                    overlay.type_text(text);
                }
            }
        }
    }

    fn ime(&mut self, ime: &Ime) {
        let mut overlay = self.overlay.borrow_mut();
        match ime {
            Ime::Enabled => self.ime_active = true,
            Ime::Disabled => self.ime_active = false,
            Ime::Preedit(text, _) => overlay.set_preedit(text.clone()),
            Ime::Commit(text) => {
                overlay.set_preedit(String::new());
                overlay.type_text(text);
            }
        }
    }
}

fn redraw(app: &App) {
    if let Some(window) = app.window() {
        window.request_redraw();
    }
}

/// The session's latest frame as RGBA for the agent.
pub(super) fn snapshot(app: &App) -> anyhow::Result<Pixels> {
    let (frame, (width, height)) = app.frame().context("no screen yet")?;
    let rgba = frame
        .iter()
        .flat_map(|pixel| {
            let [_, r, g, b] = pixel.to_be_bytes();
            [r, g, b, 255]
        })
        .collect();
    Ok(Pixels {
        width: u32::from(width),
        height: u32::from(height),
        rgba,
    })
}

/// The session as the agent sees it: frames through the window's event loop, input straight
/// into the session's input queue.
struct RdpRemote {
    proxy: EventLoopProxy<SessionEvent>,
    input: RdpInputSender,
    driver: AgentDriver,
    frames: Arc<AtomicU64>,
}

impl Remote for RdpRemote {
    async fn snapshot(&mut self) -> anyhow::Result<Pixels> {
        let (sender, receiver) = oneshot::channel();
        if self.proxy.send_event(SessionEvent::Snapshot(sender)).is_err() {
            bail!("the session window closed");
        }
        receiver.await.context("the session window closed")?
    }

    async fn act(&mut self, action: &Action) -> anyhow::Result<()> {
        let events = self.driver.input(action);
        for chunk in events.chunks(EVENTS_PER_MESSAGE) {
            let mut event = RdpInputEvent::FastPath(chunk.iter().copied().collect());
            let deadline = tokio::time::Instant::now() + INPUT_QUEUE_WAIT;
            loop {
                match self.input.try_send(event) {
                    Ok(()) => break,
                    Err(mpsc::error::TrySendError::Full(back)) if tokio::time::Instant::now() < deadline => {
                        event = back;
                        tokio::time::sleep(INPUT_QUEUE_POLL).await;
                    }
                    Err(mpsc::error::TrySendError::Full(_)) => bail!("the session does not take input"),
                    Err(mpsc::error::TrySendError::Closed(_)) => bail!("the session ended"),
                }
            }
        }
        Ok(())
    }

    fn cursor(&self) -> Point {
        self.driver.cursor()
    }

    fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ai_keeps_the_pointer_while_it_works_or_waits_to_go_on() {
        for state in [State::Thinking, State::Acting, State::Approval] {
            assert!(holds_pointer(state), "{state:?}");
        }
        for state in [State::Idle, State::TakenOver] {
            assert!(!holds_pointer(state), "{state:?}");
        }
    }

    #[test]
    fn redraws_follow_the_display_between_60_and_120_a_second() {
        assert_eq!(frame_micros(Some(120_000)), 8_333);
        assert_eq!(frame_micros(Some(59_940)), 16_666);
        assert_eq!(frame_micros(Some(100_000)), 10_000);
        // Faster displays are not followed further, slower ones still get 60.
        assert_eq!(frame_micros(Some(240_000)), 8_333);
        assert_eq!(frame_micros(Some(30_000)), 16_666);
        assert_eq!(frame_micros(None), 16_666);
    }
}
