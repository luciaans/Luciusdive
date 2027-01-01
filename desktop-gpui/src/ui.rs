//! The floating widget: a slim input bar at rest, the Lucius avatar with a status pill while a
//! command is heard or runs, and a white reply card, in its own window, when there is
//! something to read.
use crate::{
    audio::{Listener, Mic, Purpose},
    engine::{Engine, Hearing, Progress},
};
use futures::{
    StreamExt,
    channel::mpsc::{UnboundedReceiver, UnboundedSender},
};
use gpui_kit::{
    Animation, AnimationExt, AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Div,
    Entity, Font, FontWeight, Hsla, Image, ImageFormat, IntoElement, MouseDownEvent, Pixels, Point,
    Render, Role, SharedString, Subscription, Task, TestSupportExt, TextRun, TitlebarOptions,
    WeakEntity, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind,
    WindowOptions,
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme, ThemeMode,
        button::{Button, ButtonVariants},
        h_flex,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement,
        spinner::Spinner,
        v_flex,
    },
    div, ease_out_quint, font, img,
    prelude::*,
    pulsating_between, px, size, transparent_black,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        CreateRectRgn, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        SetWindowRgn,
    },
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetWindowLongPtrW, GetWindowRect,
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
            SetWindowLongPtrW, SetWindowPos, WS_CAPTION, WS_EX_NOACTIVATE, WS_POPUP, WS_VISIBLE,
            WindowFromPoint,
        },
    },
};

/// The dock window never changes size, so nothing jumps. Its region is cut to what is shown, and
/// the rest neither paints nor takes clicks.
pub const WIDTH: f32 = 360.;
pub const HEIGHT: f32 = VOICE_HEIGHT + SAID_HEIGHT;
/// Shown height at rest: the input bar and its caption.
const BAR_HEIGHT: f32 = 88.;
/// What the caption takes of it. Most of the time there is none.
const CAPTION_HEIGHT: f32 = 26.;
/// Shown height with the avatar and the status pill.
const VOICE_HEIGHT: f32 = 116.;
/// What the user's own words add under the pill.
const SAID_HEIGHT: f32 = 24.;
const GAP: f32 = 6.;
// The reply card's type and box. No public picture of Skydive's card states these.
const CARD_WIDTH: f32 = 440.;
const CARD_MAX: f32 = 440.;
const CARD_PAD: f32 = 24.;
/// The drag strip above the text, and the space under it.
const CARD_HEAD: f32 = 36.;
const CARD_FOOT: f32 = 18.;
const PHRASE_SIZE: f32 = 22.;
const PHRASE_LINE: f32 = 31.;
const NOTICE_SIZE: f32 = 18.;
const NOTICE_LINE: f32 = 27.;
/// Between the headline and the detail.
const CARD_SPLIT: f32 = 10.;
/// Space between the reply card and what it is placed beside, in device pixels.
const BESIDE: i32 = 24;
/// How long a card takes to fade out.
const LEAVE: Duration = Duration::from_millis(180);
/// The listening mascot: 10 by 10 frames, read left to right, top to bottom. All are rendered from
/// one drawing, so only what should move does, and the loop closes on itself. Shown at 50 fps.
const SHEET: &[u8] = include_bytes!("../listening.png");
const COLUMNS: usize = 10;
const FRAMES: usize = COLUMNS * COLUMNS;
/// Side of one frame on screen. The art has a thinner margin than the logo's box.
const SPRITE: f32 = 66.;

/// How often a shown close mark looks for the pointer, and how many misses in a row hide it.
/// GPUI does not reliably report that the pointer left these windows, so they ask Windows.
const LOOK: Duration = Duration::from_millis(500);
const MISSES: u8 = 5;

/// A close mark: absent until its surface is pressed, gone once the pointer stays away.
#[derive(Default)]
struct Close {
    /// `None` until the first press, then whether the mark is shown.
    shown: Option<bool>,
    /// Looks in a row that found the pointer elsewhere.
    missed: u8,
    watch: Option<Task<()>>,
    /// Where the window was last seen.
    at: Option<Point<Pixels>>,
}

impl Close {
    /// Returns whether anything changed, as `hide` does.
    fn press(&mut self) -> bool {
        self.missed = 0;
        self.shown.replace(true) != Some(true)
    }

    fn hide(&mut self) -> bool {
        self.watch = None;
        let shown = self.shown == Some(true);
        if shown {
            self.shown = Some(false);
        }
        shown
    }

    /// The window reported its bounds. A new place means the press was a drag, not a click.
    /// A press that only activates the window reports the same place.
    fn moved(&mut self, at: Point<Pixels>) -> bool {
        self.at.replace(at).is_some_and(|was| was != at) && self.hide()
    }

    fn look(&mut self, over: bool) -> bool {
        self.missed = if over { 0 } else { self.missed + 1 };
        self.missed >= MISSES && self.hide()
    }

    /// Watches the pointer over `window` for the mark of `view` that `of` finds, until it hides.
    fn watch<V: 'static>(
        view: &mut V,
        of: fn(&mut V) -> &mut Self,
        window: &Window,
        cx: &mut Context<V>,
    ) {
        let Some(hwnd) = hwnd_of(window) else { return };
        of(view).watch = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                let mut at = POINT { x: 0, y: 0 };
                // SAFETY: the first writes to the point given, the second only reads it.
                let over = unsafe {
                    GetCursorPos(&mut at);
                    WindowFromPoint(at) as isize == hwnd
                };
                let looked = view.update(cx, |view, cx| {
                    if of(view).look(over) {
                        cx.notify();
                    }
                });
                if looked.is_err() {
                    break;
                }
            }
        }));
    }

    /// Fades in as `button`. On the way out it is only a picture, so it takes no clicks.
    fn mark(&self, button: Button, side: f32, ink: Hsla) -> Option<AnyElement> {
        let shown = self.shown?;
        let mark = if shown {
            button.into_any_element()
        } else {
            div()
                .size(px(side))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(IconName::Close).size_3().text_color(ink))
                .into_any_element()
        };
        Some(
            div()
                .relative()
                .child(mark)
                .with_animation(
                    ("close-mark", usize::from(shown)),
                    Animation::new(LEAVE).with_easing(ease_out_quint()),
                    move |mark, time| {
                        let seen = if shown { time } else { 1. - time };
                        mark.top(px(4. * (1. - seen))).opacity(seen)
                    },
                )
                .into_any_element(),
        )
    }
}

/// Settles `element` in from `from` pixels away, after `wait` (0 to 1) of the motion has passed.
fn enter(element: Div, id: &'static str, wait: f32, from: f32) -> AnyElement {
    element
        .relative()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(320)),
            move |element, time| {
                let time = ease_out_quint()(((time - wait) / (1. - wait)).clamp(0., 1.));
                element
                    .top(px(from * (1. - time)))
                    .opacity(0.2 + 0.8 * time)
            },
        )
        .into_any_element()
}

/// Window options both windows share. GPUI draws an unfocused window at 30 fps by default, which
/// stutters, and the widget animates almost only while another app has the focus.
pub fn window_defaults() -> WindowOptions {
    WindowOptions {
        inactive_frame_interval: None,
        ..Default::default()
    }
}

/// What worker threads tell the widget.
pub enum Event {
    Progress(Progress),
    /// Recording number `.0` started.
    Listening(u64),
    Level(u64, f32),
    /// Recording number `.0` heard a command, or listening broke down.
    Heard(u64, Result<String, String>),
    Reply(Result<String, String>),
    /// A command heard while another one ran.
    FollowUp(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Session {
    Idle,
    Starting,
    Listening,
    Running,
}

/// Which glow and badge the avatar gets when the widget is not the input bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Listening,
    Thinking,
    Acting,
    Done,
    Stopped,
    Failed,
}

impl Phase {
    /// Inner and outer colour of the glow, in `Phase` order.
    const TINTS: [(&str, &str); 6] = [
        ("#dcebff", "#7fa8ff"),
        ("#ece6ff", "#a99cf5"),
        ("#d3f1ff", "#4fbdf2"),
        ("#dbf7e8", "#6fd3a4"),
        ("#e6e8ee", "#9aa1b2"),
        ("#ffe4df", "#f28b7d"),
    ];
}

/// The soft light behind the avatar. Drawn once per tint.
fn glow((inner, outer): (&str, &str)) -> Arc<Image> {
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="200" height="200" viewBox="0 0 100 100"><defs><radialGradient id="g"><stop offset="0.4" stop-color="{inner}" stop-opacity="0.95"/><stop offset="0.7" stop-color="{outer}" stop-opacity="0.6"/><stop offset="1" stop-color="{outer}" stop-opacity="0"/></radialGradient></defs><circle cx="50" cy="50" r="50" fill="url(#g)"/></svg>"##
    );
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}

/// What a reply card shows.
#[derive(Clone, PartialEq)]
struct Card {
    phrase: SharedString,
    notice: SharedString,
}

impl Card {
    /// Grows with the wrapped text, then scrolls.
    fn height(&self, window: &Window, cx: &App) -> f32 {
        let family = cx.theme().font_family.clone();
        let measure = |text: &SharedString, size: f32, line: f32, weight| {
            if text.is_empty() {
                return 0.;
            }
            let run = TextRun {
                len: text.len(),
                font: Font {
                    weight,
                    ..font(family.clone())
                },
                ..Default::default()
            };
            let width = px(CARD_WIDTH - 2. * CARD_PAD);
            let lines = window
                .text_system()
                .shape_text(text.clone(), px(size), &[run], Some(width), None)
                .map_or(1, |lines| {
                    lines.iter().map(|l| l.wrap_boundaries().len() + 1).sum()
                });
            lines as f32 * line
        };
        let phrase = measure(&self.phrase, PHRASE_SIZE, PHRASE_LINE, FontWeight::MEDIUM);
        let notice = measure(&self.notice, NOTICE_SIZE, NOTICE_LINE, FontWeight::NORMAL);
        let split = if phrase > 0. && notice > 0. {
            CARD_SPLIT
        } else {
            0.
        };
        (CARD_HEAD + phrase + split + notice + CARD_FOOT).min(CARD_MAX)
    }
}

/// Where the user dragged the windows, kept between runs. Device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Places {
    bar: Option<(i32, i32)>,
    card: Option<(i32, i32)>,
}

impl Places {
    /// A missing or damaged file means nothing was moved.
    fn parse(text: &str) -> Self {
        let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
        let at = |name: &str| {
            let x = value[name][0].as_i64()?.try_into().ok()?;
            let y = value[name][1].as_i64()?.try_into().ok()?;
            Some((x, y))
        };
        Self {
            bar: at("bar"),
            card: at("card"),
        }
    }

    fn text(&self) -> String {
        let at = |at: Option<(i32, i32)>| at.map(|(x, y)| [x, y]);
        serde_json::json!({ "bar": at(self.bar), "card": at(self.card) }).to_string()
    }

    fn file() -> Option<PathBuf> {
        // Tests must not read or write the user's own places.
        if cfg!(test) {
            return None;
        }
        let data = PathBuf::from(std::env::var_os("APPDATA")?);
        Some(data.join("lucius").join("widget-position.json"))
    }

    fn load() -> Self {
        Self::file()
            .and_then(|file| fs::read_to_string(file).ok())
            .map_or_else(Self::default, |text| Self::parse(&text))
    }

    fn save(&self) {
        let Some(file) = Self::file() else { return };
        let written = file
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| fs::write(&file, self.text()));
        if let Err(error) = written {
            eprintln!("Lucius: could not save the widget position: {error}");
        }
    }
}

/// Left, top, right, bottom in device pixels.
type Area = [i32; 4];

/// `(x, y)` moved so a `size` window stays inside `work`.
fn keep_inside(work: Area, (x, y): (i32, i32), (width, height): (i32, i32)) -> (i32, i32) {
    (
        x.min(work[2] - width).max(work[0]),
        y.min(work[3] - height).max(work[1]),
    )
}

/// Top left of a `size` card beside `anchor` (the mouse, or a target to point at), inside `work`
/// and clear of the dock. It hangs down from the anchor, or up where there is no room, and keeps
/// a margin from the edges so it does not sit on the taskbar.
fn place(anchor: Area, work: Area, dock: Area, (width, height): (i32, i32)) -> (i32, i32) {
    let work = [
        work[0] + BESIDE,
        work[1] + BESIDE,
        work[2] - BESIDE,
        work[3] - BESIDE,
    ];
    let clamp = |x, y| keep_inside(work, (x, y), (width, height));
    let covers = |(x, y): (i32, i32)| {
        x < dock[2] && x + width > dock[0] && y < dock[3] && y + height > dock[1]
    };
    let right = anchor[2] + BESIDE;
    let x = if right + width <= work[2] {
        right
    } else {
        anchor[0] - BESIDE - width
    };
    let y = if anchor[1] + height <= work[3] {
        anchor[1]
    } else {
        anchor[3] - height
    };
    let at = clamp(x, y);
    if !covers(at) {
        return at;
    }
    [
        clamp(dock[2] + BESIDE, at.1),
        clamp(dock[0] - BESIDE - width, at.1),
    ]
    .into_iter()
    .find(|&spot| !covers(spot))
    .unwrap_or_else(|| clamp(at.0, dock[3] + BESIDE))
}

/// The reply, in a window of its own that never takes the keyboard.
struct CardView {
    /// `None` while there is nothing to show. The window then has an empty region.
    card: Option<Card>,
    leaving: bool,
    close: Close,
    owner: WeakEntity<Widget>,
}

impl Render for CardView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ink = cx.theme().primary_foreground;
        let Some(card) = &self.card else {
            return div().into_any_element();
        };
        let owner = self.owner.clone();
        let label = SharedString::from(format!("{}\n{}", card.phrase, card.notice));
        let dismiss = Button::new("dismiss")
            .ghost()
            .small()
            .child(Icon::new(IconName::Close).size_4().text_color(ink))
            .rounded_full()
            .accessibility_label("Dismiss reply")
            .on_click(move |_, _, cx| {
                let _ = owner.update(cx, |owner, cx| {
                    owner.dismiss();
                    cx.notify();
                });
            });
        let leaving = self.leaving;
        // Each line of a new reply settles after the one above. A leaving card moves as one.
        let line = move |text: Div, id, wait| {
            if leaving {
                text.into_any_element()
            } else {
                enter(text, id, wait, 8.)
            }
        };
        let body = v_flex()
            .size_full()
            .capture_any_mouse_down(cx.listener(|view, _: &MouseDownEvent, window, cx| {
                if view.close.press() {
                    cx.notify();
                }
                Close::watch(view, |view| &mut view.close, window, cx);
            }))
            .rounded(px(24.))
            .bg(cx.theme().primary)
            .text_color(ink)
            .child(
                h_flex()
                    .flex_none()
                    .h(px(CARD_HEAD))
                    .pr_2()
                    .child(
                        h_flex()
                            .id("drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex_1()
                            .h_full()
                            .pl(px(32.))
                            .justify_center()
                            .child(
                                Icon::new(IconName::GripHorizontal)
                                    .size_4()
                                    .text_color(ink.opacity(0.35)),
                            ),
                    )
                    // Keeps its width while the mark is away, so the grip stays put.
                    .child(
                        div()
                            .w_6()
                            .flex_none()
                            .children(self.close.mark(dismiss, 24., ink)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(CARD_PAD))
                    .pb(px(CARD_FOOT))
                    .child(
                        v_flex()
                            .id("reply-text")
                            .size_full()
                            .gap(px(CARD_SPLIT))
                            .when(!card.phrase.is_empty(), |reply| {
                                let phrase = div()
                                    .flex_none()
                                    .text_size(px(PHRASE_SIZE))
                                    .line_height(px(PHRASE_LINE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(card.phrase.clone());
                                reply.child(line(phrase, "phrase", 0.15))
                            })
                            .when(!card.notice.is_empty(), |reply| {
                                let notice = div()
                                    .flex_none()
                                    .text_size(px(NOTICE_SIZE))
                                    .line_height(px(NOTICE_LINE))
                                    .text_color(ink.opacity(0.75))
                                    .child(card.notice.clone());
                                reply.child(line(notice, "notice", 0.35))
                            })
                            .overflow_y_scrollbar(),
                    ),
            );
        let body = if leaving {
            body.into_any_element()
        } else {
            body.id("reply")
                .test_support()
                .role(Role::Status)
                .aria_label(label.clone())
                .into_any_element()
        };
        // Rises in, gathers speed as it sinks out. A new text restarts it, a repeated draw does not.
        let key = SharedString::from(format!("{leaving}{label}"));
        div()
            .size_full()
            .relative()
            .child(div().relative().size_full().child(body).with_animation(
                gpui_kit::ElementId::Name(key),
                Animation::new(if leaving { LEAVE } else { LEAVE * 2 }),
                move |frame, time| {
                    let shown = if leaving {
                        1. - time * time
                    } else {
                        ease_out_quint()(time)
                    };
                    frame.top(px(14. * (1. - shown))).opacity(shown)
                },
            ))
            .into_any_element()
    }
}

pub struct Widget {
    engine: Arc<Engine>,
    events: UnboundedSender<Event>,
    session: Session,
    /// The command as typed or heard. Shown apart from the reply, never as one.
    said: SharedString,
    phrase: SharedString,
    notice: SharedString,
    /// The notice is about the daemon connection, so a working connection removes it.
    link_notice: bool,
    stage: String,
    connection: String,
    editing: bool,
    input: Entity<InputState>,
    /// The user turned listening on. It then resumes after every command until turned off.
    hands_free: bool,
    recording: u64,
    /// Set to stop the listening thread.
    mic: Arc<AtomicBool>,
    /// Set to stop the barge-in thread.
    barge_in: Arc<AtomicBool>,
    level: f32,
    /// How loud the room is, learned while listening.
    floor: Option<f32>,
    follow_up: Option<String>,
    logo: Arc<Image>,
    sheet: Arc<Image>,
    glows: [Arc<Image>; 6],
    /// How the last command ended.
    outcome: Phase,
    /// The glow being faded from and the one shown.
    glow: (Phase, Phase),
    /// The reply on screen and its window.
    card: Option<Card>,
    card_window: Option<(AnyWindowHandle, Entity<CardView>)>,
    /// Where the widget last put the card.
    placed: Option<(i32, i32)>,
    /// Where the user dragged the windows. Later replies and runs go there.
    places: Places,
    /// Saves the places once a drag settles.
    saving: Task<()>,
    /// The dock's window handle.
    hwnd: Option<isize>,
    /// Height the window region is cut to.
    height: f32,
    /// Whether the dock shows the input bar rather than the avatar.
    bar: bool,
    close: Close,
    _subscriptions: Vec<Subscription>,
    _inbox: Task<()>,
}

/// The widget is dark whatever the system theme is, and only its surfaces paint: its window is
/// transparent.
pub fn theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.background = transparent_black();
        // Not `.SystemUIFont`, which follows the icon title font the user may have changed.
        theme.font_family = "Segoe UI".into();
    });
}

fn stage_label(stage: &str) -> &'static str {
    match stage {
        "connecting" => "Starting…",
        "ready" => "Sending command…",
        "text" => "Sending…",
        "starting" => "Starting agent…",
        "initializing" => "Connecting to agent…",
        "opening" => "Opening session…",
        "resuming" => "Resuming session…",
        "loading" => "Loading session…",
        "prompting" => "Processing command…",
        "observing" => "Reading screen…",
        "checking" => "Checking desktop action…",
        "settling" => "Checking result…",
        "working" => "Controlling desktop…",
        "paused" => "Waiting for a new command",
        "editing" => "Waiting for your input",
        "reviewing" => "Waiting for your review",
        "terminated" => "Ready for a new command",
        "cancelling" => "Stopping command…",
        "offline" => "Offline",
        _ => "Processing…",
    }
}

impl Widget {
    pub fn new(
        engine: Arc<Engine>,
        events: UnboundedSender<Event>,
        mut inbox: UnboundedReceiver<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Talk or type")
                .validate(|text, _| text.encode_utf16().count() <= 2000)
        });
        let this = cx.weak_entity();
        let subscriptions = vec![
            cx.subscribe_in(&input, window, Self::on_input),
            cx.observe_self(Self::sync_card),
            cx.observe_window_bounds(window, |this, window, cx| {
                if this.close.moved(window.bounds().origin) {
                    cx.notify();
                }
                this.moved(cx)
            }),
            // The app ends with its last window, so the card goes with the dock.
            cx.on_release(|this, cx| {
                if let Some((card, _)) = this.card_window.take() {
                    let _ = card.update(cx, |_, window, _| window.remove_window());
                }
            }),
            // Escape must work whatever has the focus, also while no input is shown.
            cx.intercept_keystrokes(move |event, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = this.update(cx, |this, cx| this.escape(window, cx));
                }
            }),
        ];
        let mut widget = Self {
            engine,
            events,
            session: Session::Idle,
            said: "".into(),
            phrase: "".into(),
            notice: "".into(),
            link_notice: false,
            stage: "connecting".into(),
            connection: "connecting".into(),
            editing: false,
            input,
            hands_free: false,
            recording: 0,
            mic: Arc::default(),
            barge_in: Arc::default(),
            level: 0.,
            floor: None,
            follow_up: None,
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../../desktop/logo.png").to_vec(),
            )),
            sheet: Arc::new(Image::from_bytes(ImageFormat::Png, SHEET.to_vec())),
            glows: Phase::TINTS.map(glow),
            outcome: Phase::Done,
            glow: (Phase::Done, Phase::Done),
            card: None,
            card_window: None,
            placed: None,
            places: Places::load(),
            saving: Task::ready(()),
            hwnd: None,
            height: 0.,
            bar: true,
            close: Close::default(),
            _subscriptions: subscriptions,
            _inbox: cx.spawn_in(window, async move |this, cx| {
                while let Some(event) = inbox.next().await {
                    if this
                        .update(cx, |this, cx| this.on_event(event, cx))
                        .is_err()
                    {
                        return;
                    }
                }
            }),
        };
        widget.open_card(cx);
        widget
    }

    fn on_input(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => self.edit(cx),
            InputEvent::PressEnter { .. } => {
                let text = input.read(cx).value().trim().to_owned();
                if self.session != Session::Running && !text.is_empty() {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    self.send(text, cx);
                }
            }
            InputEvent::Blur if input.read(cx).value().is_empty() => {
                self.editing = false;
                cx.notify();
            }
            _ => {}
        }
    }

    /// Replaces the last reply with the input.
    fn edit(&mut self, cx: &mut Context<Self>) {
        self.editing = true;
        self.said = "".into();
        self.phrase = "".into();
        self.notice = "".into();
        cx.notify();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.session {
            Session::Running => self.cancel(),
            Session::Starting | Session::Listening => self.stop_listening(),
            Session::Idle if self.shows_input(cx) || self.has_reply() => {
                self.input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.dismiss();
                window.blur(cx);
            }
            _ => return,
        }
        cx.notify();
    }

    fn press(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.close.press() {
            cx.notify();
        }
        Close::watch(self, |this| &mut this.close, window, cx);
    }

    fn dismiss(&mut self) {
        self.editing = false;
        self.said = "".into();
        self.phrase = "".into();
        self.notice = "".into();
    }

    fn cancel(&self) {
        let engine = self.engine.clone();
        thread::spawn(move || engine.cancel());
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        match self.session {
            Session::Running => self.cancel(),
            Session::Starting | Session::Listening => self.stop_listening(),
            Session::Idle => {
                self.hands_free = true;
                self.dismiss();
                self.listen();
            }
        }
        cx.notify();
    }

    /// Ends the current recording. Whatever it still reports is ignored.
    fn release_mic(&mut self) {
        self.mic.store(true, Ordering::Relaxed);
        self.recording += 1;
        self.level = 0.;
        self.floor = None;
    }

    fn stop_listening(&mut self) {
        self.release_mic();
        self.hands_free = false;
        self.session = Session::Idle;
    }

    /// Waits for the next command and leaves the last reply on screen.
    fn listen(&mut self) {
        self.release_mic();
        self.session = Session::Starting;
        self.mic = Arc::default();
        if cfg!(test) {
            return;
        }
        let (id, stop) = (self.recording, self.mic.clone());
        let (engine, events) = (self.engine.clone(), self.events.clone());
        thread::spawn(move || {
            let tell = |event| {
                let _ = events.unbounded_send(event);
            };
            let Ok(mic) = Mic::open() else {
                return tell(Event::Heard(
                    id,
                    Err("Microphone unavailable. Check mic permissions.".into()),
                ));
            };
            tell(Event::Listening(id));
            let on_level = |level| tell(Event::Level(id, level));
            let listener: Listener<Hearing> = {
                let engine = engine.clone();
                Arc::new(move |wav| engine.hear(wav))
            };
            while let Some(clip) =
                mic.capture(Purpose::Command, &stop, on_level, Some(listener.clone()))
            {
                if mic.lost() {
                    return tell(Event::Heard(id, Err("Microphone disconnected.".into())));
                }
                if !clip.spoke {
                    continue;
                }
                // Recognizing takes a moment, and the glow must not freeze mid-swing.
                tell(Event::Level(id, 0.));
                let (hearing, silence) = match clip.heard {
                    Some(hearing) => (hearing, clip.silence),
                    None => {
                        let start = Instant::now();
                        let hearing = engine.hear(&clip.wav).0;
                        (hearing, clip.silence + start.elapsed())
                    }
                };
                // Turned off while the recognizer worked.
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                engine.heard(&clip.wav, &hearing, silence);
                match hearing.command {
                    Ok(None) => {}
                    Ok(Some(text)) => return tell(Event::Heard(id, Ok(text))),
                    Err(error) => return tell(Event::Heard(id, Err(error))),
                }
            }
        });
    }

    fn send(&mut self, command: String, cx: &mut Context<Self>) {
        self.release_mic();
        self.editing = false;
        self.session = Session::Running;
        self.said = command.trim().to_owned().into();
        self.phrase = "".into();
        self.notice = "".into();
        self.stage = "text".into();
        cx.notify();
        let (engine, events) = (self.engine.clone(), self.events.clone());
        thread::spawn(move || {
            let _ = events.unbounded_send(Event::Reply(engine.send(&command)));
        });
        self.listen_for_interruption();
    }

    /// Keeps the mic open while a command runs. Without a mic there is only Escape and the button.
    fn listen_for_interruption(&mut self) {
        self.barge_in = Arc::default();
        let (stop, engine, events) = (
            self.barge_in.clone(),
            self.engine.clone(),
            self.events.clone(),
        );
        if cfg!(test) {
            return;
        }
        thread::spawn(move || {
            let Ok(mic) = Mic::open() else { return };
            while let Some(clip) = mic.capture::<()>(Purpose::BargeIn, &stop, |_| {}, None) {
                if clip.spoke
                    && let Some(next) = engine.interrupt(&clip.wav)
                {
                    if !next.is_empty() {
                        let _ = events.unbounded_send(Event::FollowUp(next));
                    }
                    return;
                }
                if mic.lost() {
                    return;
                }
            }
        });
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Progress(progress) => {
                // The status is polled, so most reports change nothing and must not redraw.
                if self.on_progress(progress) {
                    cx.notify();
                }
                return;
            }
            Event::Listening(id) if id == self.recording => self.session = Session::Listening,
            Event::Level(id, level) if id == self.recording => {
                let level = above_noise(&mut self.floor, level);
                if self.session != Session::Listening || self.level == level {
                    return;
                }
                self.level = level;
            }
            Event::Heard(id, heard) if id == self.recording => match heard {
                Ok(text) => return self.send(text, cx),
                Err(error) => {
                    self.stop_listening();
                    self.outcome = Phase::Failed;
                    self.phrase = "".into();
                    self.set_notice(error, false);
                }
            },
            Event::Reply(reply) => {
                self.barge_in.store(true, Ordering::Relaxed);
                self.session = Session::Idle;
                if self.stage == "text" {
                    self.stage.clone_from(&self.connection);
                }
                match reply {
                    // The engine puts the command above its answer.
                    Ok(answer) => self.display(
                        answer
                            .strip_prefix(&*self.said)
                            .filter(|rest| rest.is_empty() || rest.starts_with('\n'))
                            .unwrap_or(&answer),
                    ),
                    Err(error) => {
                        self.outcome = if error == "Cancelled." {
                            Phase::Stopped
                        } else {
                            Phase::Failed
                        };
                        self.set_notice(error, false);
                    }
                }
                if let Some(next) = self.follow_up.take() {
                    return self.send(next, cx);
                }
                if self.hands_free {
                    self.listen();
                }
            }
            // The interrupted command answers from another thread, so it may still be running.
            Event::FollowUp(next) if self.session == Session::Running => {
                self.follow_up = Some(next);
                return;
            }
            Event::FollowUp(next) => return self.send(next, cx),
            _ => return,
        }
        cx.notify();
    }

    /// Returns whether anything changed.
    fn on_progress(&mut self, progress: Progress) -> bool {
        let view = |this: &Self| {
            (
                (this.stage.clone(), this.connection.clone()),
                (this.phrase.clone(), this.notice.clone(), this.said.clone()),
            )
        };
        let before = view(self);
        let stage = progress.stage.as_deref();
        if let Some(stage) = stage {
            self.stage = stage.into();
        }
        if let Some(stage @ ("ready" | "offline" | "connecting")) = stage {
            self.connection = stage.into();
        } else if progress.agent.is_some() {
            self.connection = "ready".into();
        }
        if self.link_notice && progress.agent.is_some() {
            self.set_notice("", false);
        }
        if let Some(error) = progress.error {
            self.outcome = Phase::Failed;
            self.set_notice(error, true);
        }
        if let Some(said) = progress.said {
            self.said = said.into();
        }
        view(self) != before
    }

    fn set_notice(&mut self, notice: impl Into<SharedString>, about_link: bool) {
        let mut notice = notice.into();
        // The agent CLI is missing, and the raw code means nothing to the user.
        if &*notice == "shell_not_found" {
            notice =
                "This agent isn't installed. Say \"pakai claude\" or \"pakai opencode\" to switch."
                    .into();
        }
        self.notice = notice;
        self.link_notice = about_link;
    }

    /// The first line is the headline, the rest is detail.
    fn display(&mut self, text: &str) {
        self.outcome = Phase::Done;
        let text = text.trim();
        let line = text.lines().next().unwrap_or_default();
        let end = line
            .char_indices()
            .nth(512)
            .map_or(line.len(), |(at, _)| at);
        self.phrase = line[..end].to_owned().into();
        self.set_notice(text[end..].trim().to_owned(), false);
    }

    fn shows_input(&self, cx: &App) -> bool {
        match self.session {
            Session::Running => false,
            _ if self.editing || !self.input.read(cx).value().is_empty() => true,
            session => session == Session::Idle && !self.has_reply(),
        }
    }

    fn phase(&self) -> Phase {
        match self.session {
            Session::Starting | Session::Listening => Phase::Listening,
            Session::Running => match &*self.stage {
                "observing" | "checking" | "settling" | "working" => Phase::Acting,
                _ => Phase::Thinking,
            },
            Session::Idle => self.outcome,
        }
    }

    /// The caption under the bar, only when it says something the user can use.
    fn caption(&self) -> Option<SharedString> {
        match self.session {
            // Typing while the mic is on still says so.
            Session::Starting | Session::Listening => Some(self.pill_label().into()),
            _ if matches!(&*self.stage, "ready" | "terminated") => None,
            _ => Some(stage_label(&self.stage).into()),
        }
    }

    /// One or two words for the pill.
    fn pill_label(&self) -> &'static str {
        match self.session {
            Session::Starting | Session::Listening => "Listening",
            Session::Running => match &*self.stage {
                "observing" => "Looking",
                "checking" | "settling" => "Checking",
                "working" => "Working",
                "cancelling" => "Stopping",
                _ => "Thinking",
            },
            Session::Idle => match (&*self.stage, self.outcome) {
                ("paused" | "editing" | "reviewing", _) => stage_label(&self.stage),
                (_, Phase::Failed) => "Couldn't finish",
                (_, Phase::Stopped) => "Stopped",
                _ => "Done",
            },
        }
    }

    fn render_status(&self, status: SharedString) -> impl IntoElement {
        let fade = gpui_kit::ElementId::Name(status.clone());
        div()
            .id("status")
            .test_support()
            .role(Role::Status)
            .aria_label(status.clone())
            .min_w_0()
            .truncate()
            .text_xs()
            .child(div().child(status).with_animation(
                fade,
                Animation::new(LEAVE).with_easing(ease_out_quint()),
                |text, time| text.opacity(time),
            ))
    }

    fn render_logo(&self) -> impl IntoElement {
        img(self.logo.clone()).size_3p5().flex_none()
    }

    fn render_close(&self, cx: &App) -> impl IntoElement {
        let button = Button::new("close")
            .ghost()
            .xsmall()
            .icon(IconName::Close)
            .rounded_full()
            .bg(cx.theme().popover.opacity(0.8))
            .accessibility_label("Close Lucius")
            .on_click(|_, window, _| window.remove_window());
        let ink = cx.theme().popover_foreground;
        div()
            .absolute()
            .top_0()
            .right_0()
            .children(self.close.mark(button, 20., ink))
    }

    /// The input bar at rest, with the status under it. The caption and dots drag the window.
    fn render_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let dot = cx.theme().muted_foreground;
        let field = surface(cx)
            .capture_any_mouse_down(cx.listener(Self::press))
            .flex()
            .items_center()
            .flex_none()
            .w_full()
            .h(px(44.))
            .rounded_2xl()
            .pl_3()
            .pr_1p5()
            .gap_2()
            .child(
                div().flex_1().min_w_0().text_sm().child(
                    Input::new(&self.input)
                        .id("command")
                        .aria_label("Type a command")
                        .appearance(false)
                        .px_0(),
                ),
            )
            .child(
                h_flex()
                    .id("drag-dots")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_none()
                    .h_full()
                    .px_0p5()
                    .child(Icon::new(IconName::GripVertical).size_4().text_color(dot)),
            )
            .child(self.render_mic(cx));
        let caption = self.caption().map(|caption| {
            surface(cx)
                .id("drag")
                .capture_any_mouse_down(cx.listener(Self::press))
                .window_control_area(WindowControlArea::Drag)
                .flex()
                .items_center()
                .h(px(22.))
                .max_w_full()
                .px_2()
                .gap_1p5()
                .rounded_full()
                .child(self.render_logo())
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Lucius"),
                )
                .text_color(cx.theme().muted_foreground)
                .child(self.render_status(caption))
        });
        v_flex()
            .relative()
            .w_full()
            // Room for the close mark on the bar's corner.
            .pt(px(6.))
            .px(px(6.))
            .items_center()
            .gap_1()
            .child(enter(div().w_full().child(field), "bar-field", 0., -8.))
            // The caption follows the field down.
            .children(caption.map(|caption| {
                enter(
                    div().flex().justify_center().max_w_full().child(caption),
                    "bar-caption",
                    0.25,
                    -6.,
                )
            }))
            .child(self.render_close(cx))
    }

    /// The Lucius logo in its glow. It plays its sprite frames while listening, breathes while
    /// busy and cross-fades between states. The badge shows the voice level.
    fn render_avatar(&self, cx: &App) -> AnyElement {
        let phase = self.phase();
        let from = self.glows[self.glow.0 as usize].clone();
        let (glow, logo) = (self.glows[phase as usize].clone(), self.logo.clone());
        let (sheet, voice) = (self.sheet.clone(), self.level);
        let (fill, edge, ink) = (
            cx.theme().popover,
            cx.theme().border,
            cx.theme().popover_foreground,
        );
        let draw = move |side: f32, swell: f32| {
            let centered = || {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
            };
            // Redraws with the screen, only while listening: stepped timers land 17 to 51 ms apart
            // on Windows, which stutters. Reduced motion holds the first frame.
            let mascot = if phase == Phase::Listening {
                div()
                    .relative()
                    .size(px(SPRITE))
                    .overflow_hidden()
                    .child(
                        img(sheet.clone())
                            .absolute()
                            .size(px(COLUMNS as f32 * SPRITE))
                            .with_animation(
                                "listening",
                                Animation::new(Duration::from_millis(FRAMES as u64 * 1000 / 50))
                                    .repeat(),
                                |sheet, time| {
                                    let frame = (time * FRAMES as f32) as usize % FRAMES;
                                    sheet
                                        .left(px(-SPRITE * (frame % COLUMNS) as f32))
                                        .top(px(-SPRITE * (frame / COLUMNS) as f32))
                                },
                            ),
                    )
                    .into_any_element()
            } else {
                img(logo.clone())
                    .size(px(54. + 6. * swell))
                    .into_any_element()
            };
            [
                centered()
                    .child(img(from.clone()).size(px(side)).with_animation(
                        ("glow-out", phase as usize),
                        Animation::new(Duration::from_millis(320)),
                        |from, time| from.opacity(1. - time),
                    ))
                    .into_any_element(),
                centered()
                    .child(img(glow.clone()).size(px(side)).with_animation(
                        ("glow-in", phase as usize),
                        Animation::new(Duration::from_millis(320)),
                        |glow, time| glow.opacity(time),
                    ))
                    .into_any_element(),
                centered().child(mascot).into_any_element(),
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .h(px(18.))
                    .min_w(px(18.))
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(edge)
                    .bg(fill)
                    .child(badge(phase, voice, ink))
                    .into_any_element(),
            ]
        };
        let avatar = div()
            .id("drag")
            .window_control_area(WindowControlArea::Drag)
            .relative()
            .flex_none()
            .size(px(72.));
        // Acting breathes twice as fast as thinking.
        let beat = match phase {
            Phase::Thinking => Some(1600),
            Phase::Acting => Some(800),
            _ => None,
        };
        match beat {
            Some(beat) => avatar
                .with_animation(
                    "breathe",
                    Animation::new(Duration::from_millis(beat))
                        .repeat()
                        .with_easing(pulsating_between(0., 1.)),
                    // The logo swells with its glow.
                    move |avatar, time| avatar.children(draw(66. + 6. * time, 0.3 * time)),
                )
                .into_any_element(),
            None => avatar.children(draw(66., 0.)).into_any_element(),
        }
    }

    fn render_voice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let avatar = div()
            .relative()
            .capture_any_mouse_down(cx.listener(Self::press))
            .flex()
            .justify_center()
            .w(px(120.))
            .child(self.render_avatar(cx))
            .child(self.render_close(cx));
        let pill = surface(cx)
            .capture_any_mouse_down(cx.listener(Self::press))
            .flex()
            .items_center()
            .flex_none()
            .h(px(30.))
            .max_w_full()
            .rounded_full()
            .pl_3()
            .pr(px(3.))
            .gap_2()
            .child(self.render_status(self.pill_label().into()))
            // A command is running and the mic reopens after it.
            .when(
                self.session == Session::Running && self.hands_free,
                |pill| {
                    pill.child(
                        Icon::new(IconName::Mic)
                            .size_3()
                            .text_color(cx.theme().muted_foreground),
                    )
                },
            )
            .when(self.session != Session::Running, |pill| {
                pill.child(
                    Button::new("type")
                        .ghost()
                        .xsmall()
                        .icon(IconName::Keyboard)
                        .rounded_full()
                        .accessibility_label("Type a command")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.edit(cx);
                            this.input.update(cx, |input, cx| input.focus(window, cx));
                        })),
                )
            })
            .child(self.render_mic(cx));
        v_flex()
            .w_full()
            .items_center()
            .gap(px(2.))
            .child(enter(avatar, "voice-avatar", 0., -10.))
            // The pill follows the avatar down.
            .child(enter(
                div().flex().justify_center().max_w_full().child(pill),
                "voice-pill",
                0.3,
                -8.,
            ))
            .when(self.shows_said(), |voice| {
                voice.child(
                    div().h(px(SAID_HEIGHT - 2.)).pt_1().max_w(px(300.)).child(
                        surface(cx)
                            .id("said")
                            .test_support()
                            .aria_label(self.said.clone())
                            .px_2()
                            .rounded_full()
                            .opacity(0.85)
                            .text_xs()
                            .italic()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(SharedString::from(format!("“{}”", self.said))),
                    ),
                )
            })
    }

    fn shows_said(&self) -> bool {
        !self.said.is_empty() && (self.session == Session::Running || self.has_reply())
    }

    fn has_reply(&self) -> bool {
        !self.phrase.is_empty() || !self.notice.is_empty()
    }

    /// Remembers the card's place if the user moved it.
    fn keep_position(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        let at = window
            .update(cx, |_, window, _| hwnd_of(window).and_then(window_area))
            .ok()
            .flatten();
        if let Some([x, y, ..]) = at
            && self.placed != Some((x, y))
        {
            self.places.card = Some((x, y));
        }
    }

    /// A window moved. Dragging reports every step, so wait for it to stop.
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.saving = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some([x, y, ..]) = this.hwnd.and_then(window_area) {
                    this.places.bar = Some((x, y));
                }
                if this.card.is_some()
                    && let Some((window, _)) = this.card_window.clone()
                {
                    this.keep_position(window, cx);
                }
                this.places.save();
            });
        });
    }

    /// Shows, updates or hides the card to match the reply.
    fn sync_card(&mut self, cx: &mut Context<Self>) {
        let card = self.has_reply().then(|| Card {
            phrase: self.phrase.clone(),
            notice: self.notice.clone(),
        });
        // Until the window is open, `open_card` calls this again.
        let Some((window, view)) = self.card_window.clone() else {
            return;
        };
        if card == self.card {
            return;
        }
        let fresh = self.card.is_none();
        self.card = card.clone();
        if !fresh {
            self.keep_position(window, cx);
        }
        match card {
            Some(card) => {
                let Ok(height) = window.update(cx, |_, window, cx| card.height(window, cx)) else {
                    return;
                };
                view.update(cx, |view, cx| {
                    view.card = Some(card);
                    view.leaving = false;
                    view.close = Close::default();
                    cx.notify();
                });
                self.settle_card(window, Some(height), fresh, cx);
            }
            None => {
                view.update(cx, |view, cx| {
                    view.leaving = true;
                    view.close = Close::default();
                    cx.notify();
                });
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LEAVE).await;
                    let _ = this.update(cx, |this, cx| {
                        // A newer reply may have taken the window meanwhile.
                        if this.card.is_none() {
                            view.update(cx, |view, cx| {
                                view.card = None;
                                cx.notify();
                            });
                            this.settle_card(window, None, false, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Opens the card window, empty, without taking the focus.
    fn open_card(&mut self, cx: &mut Context<Self>) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Default::default(),
                size(px(CARD_WIDTH), px(46.)),
            ))),
            titlebar: Some(TitlebarOptions {
                title: Some("Lucius".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            kind: WindowKind::PopUp,
            focus: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..window_defaults()
        };
        let owner = cx.weak_entity();
        cx.spawn(async move |this, cx| {
            let opened = cx.update(|cx| {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    cx.new(|cx| {
                        cx.observe_window_bounds(window, |view: &mut CardView, window, cx| {
                            if view.close.moved(window.bounds().origin) {
                                cx.notify();
                            }
                            let _ = view.owner.update(cx, |owner, cx| owner.moved(cx));
                        })
                        .detach();
                        CardView {
                            card: None,
                            leaving: false,
                            close: Close::default(),
                            owner,
                        }
                    })
                })
            });
            let opened = opened.await;
            let _ = this.update(cx, |this, cx| match opened {
                Ok((window, view)) => {
                    this.card_window = Some((window, view));
                    this.settle_card(window, None, false, cx);
                    this.sync_card(cx);
                }
                Err(error) => eprintln!("Lucius: {error:#}"),
            });
        })
        .detach();
    }

    /// Makes the card a bare window that cannot take focus, then shows it `height` high, or not
    /// at all. A `fresh` card goes to the pinned place or beside the mouse.
    fn settle_card(
        &mut self,
        window: AnyWindowHandle,
        height: Option<f32>,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(card) = window
            .update(cx, |_, window, _| hwnd_of(window))
            .ok()
            .flatten()
        else {
            return;
        };
        let shown = height.is_some();
        let height = height.unwrap_or(46.);
        // shortcut: the dock's scale decides the size used for placing. Read the target
        // monitor's DPI if mixed-DPI screens put the card partly off screen.
        let scale = self.hwnd.map_or(1., dpi_scale);
        let device = move |length: f32| (length * scale).round() as i32;
        let size = (device(CARD_WIDTH), device(height));
        let mut cursor = POINT { x: 0, y: 0 };
        // SAFETY: writes to the point given.
        unsafe { GetCursorPos(&mut cursor) };
        let current = if fresh {
            None
        } else {
            window_area(card).map(|[x, y, ..]| (x, y))
        };
        let at = match current.or(self.places.card) {
            // Where it is or was dragged to, pushed back inside that monitor.
            Some((x, y)) => keep_inside(work_area(POINT { x, y }), (x, y), size),
            None => {
                let mut dock = self.hwnd.and_then(window_area).unwrap_or_default();
                dock[3] = dock[1] + device(self.height);
                let mouse = [cursor.x, cursor.y, cursor.x, cursor.y];
                place(mouse, work_area(cursor), dock, size)
            }
        };
        if shown {
            self.placed = Some(at);
        }
        cx.spawn(async move |this, cx| {
            let hwnd = card as HWND;
            // SAFETY: `hwnd` is the card window, and these calls only fail on a closed one.
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | (style & WS_VISIBLE)) as isize);
                let extra = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, extra | WS_EX_NOACTIVATE as isize);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED;
                // Moved first, so the size is measured at the new monitor's DPI.
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    at.0,
                    at.1,
                    0,
                    0,
                    flags | SWP_NOSIZE,
                );
                let scale = dpi_scale(card);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    (CARD_WIDTH * scale).round() as i32,
                    (height * scale).round() as i32,
                    flags | SWP_NOMOVE,
                );
                // Hidden by region, so showing a card never shows or activates a window.
                let region = if shown {
                    std::ptr::null_mut()
                } else {
                    CreateRectRgn(0, 0, 0, 0)
                };
                SetWindowRgn(hwnd, region, 1);
            }
            if shown {
                // Where Windows really put it, so only a drag counts as one.
                let _ = this.update(cx, |this, _| {
                    this.placed = window_area(card).map(|[x, y, ..]| (x, y));
                });
            }
        })
        .detach();
    }

    fn render_mic(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (icon, label) = match self.session {
            Session::Idle => (IconName::Mic, "Start listening"),
            Session::Starting | Session::Listening => (IconName::Square, "Stop listening"),
            Session::Running => (IconName::Square, "Cancel command"),
        };
        Button::new("mic")
            .primary()
            .small()
            .icon(icon)
            .rounded_full()
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
    }
}

/// What of a mic level is worth showing: nothing until it clearly exceeds the room's noise.
fn above_noise(floor: &mut Option<f32>, level: f32) -> f32 {
    if level <= 0. {
        return 0.;
    }
    // Falls at once to a quieter room and creeps up to a louder one.
    let room = floor.map_or(level, |room| level.min(room + (level - room) * 0.005));
    *floor = Some(room);
    let voice = (level - room.max(0.15) - 0.1) / 0.35;
    (voice.clamp(0., 1.) * 20.).round() / 20.
}

/// The avatar's corner mark.
fn badge(phase: Phase, level: f32, ink: Hsla) -> AnyElement {
    let icon = |name| Icon::new(name).size_3().text_color(ink).into_any_element();
    match phase {
        // Five bars, so a dead mic is visible at once.
        Phase::Listening => h_flex()
            .h(px(12.))
            .justify_center()
            .gap(px(2.))
            .children([0.5, 0.8, 1., 0.8, 0.5].map(|weight| {
                div()
                    .w(px(2.))
                    .rounded_full()
                    .bg(ink)
                    .h(px((level * weight * 12.).max(2.)))
            }))
            .into_any_element(),
        Phase::Thinking | Phase::Acting => Spinner::new().xsmall().color(ink).into_any_element(),
        Phase::Done => icon(IconName::Check),
        Phase::Stopped => icon(IconName::Pause),
        Phase::Failed => icon(IconName::TriangleAlert),
    }
}

fn hwnd_of(window: &Window) -> Option<isize> {
    if cfg!(test) {
        return None;
    }
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
        _ => None,
    }
}

fn window_area(hwnd: isize) -> Option<Area> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: writes to the rectangle given.
    let found = unsafe { GetWindowRect(hwnd as HWND, &mut rect) } != 0;
    found.then_some([rect.left, rect.top, rect.right, rect.bottom])
}

/// The usable area of the monitor at `point`.
fn work_area(point: POINT) -> Area {
    let empty = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: empty,
        rcWork: empty,
        dwFlags: 0,
    };
    // SAFETY: the nearest monitor always exists, and `info` states its size.
    unsafe { GetMonitorInfoW(MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST), &mut info) };
    let work = info.rcWork;
    [work.left, work.top, work.right, work.bottom]
}

fn dpi_scale(hwnd: isize) -> f32 {
    // SAFETY: returns 0 for a closed window.
    match unsafe { GetDpiForWindow(hwnd as HWND) } {
        0 => 1.,
        dpi => dpi as f32 / 96.,
    }
}

/// Makes the dock a bare popup, then shows and hit-tests only its top `height` pixels. GPUI
/// creates popups with a caption style, which Windows draws as thin lines around them.
fn shape(hwnd: isize, height: f32, restore: Option<(i32, i32)>, cx: &mut Context<Widget>) {
    // Outside the draw: these calls send messages back into the window.
    cx.foreground_executor()
        .spawn(async move {
            if let Some((x, y)) = restore {
                let scale = dpi_scale(hwnd);
                let size = (
                    (WIDTH * scale).round() as i32,
                    (BAR_HEIGHT * scale).round() as i32,
                );
                let (x, y) = keep_inside(work_area(POINT { x, y }), (x, y), size);
                // Moved first, so the size below is measured at that monitor's DPI.
                // SAFETY: only fails on a closed window.
                unsafe {
                    SetWindowPos(
                        hwnd as HWND,
                        std::ptr::null_mut(),
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
            }
            let scale = dpi_scale(hwnd);
            let device = |length: f32| (length * scale).round() as i32;
            let hwnd = hwnd as HWND;
            // SAFETY: `hwnd` is the dock window, and these calls only fail on a closed one.
            unsafe {
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
                if style & WS_CAPTION != 0 {
                    SetWindowLongPtrW(hwnd, GWL_STYLE, (WS_POPUP | (style & WS_VISIBLE)) as isize);
                    SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        0,
                        0,
                        device(WIDTH),
                        device(HEIGHT),
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                }
                let region = CreateRectRgn(0, 0, device(WIDTH), device(height));
                SetWindowRgn(hwnd, region, 1);
            }
        })
        .detach();
}

/// The dark surface of the floating bar and pills.
fn surface(cx: &App) -> Div {
    div()
        .border_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().popover)
        .text_color(cx.theme().popover_foreground)
}

impl Drop for Widget {
    fn drop(&mut self) {
        self.mic.store(true, Ordering::Relaxed);
        self.barge_in.store(true, Ordering::Relaxed);
    }
}

impl Render for Widget {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bar = self.shows_input(cx);
        let phase = self.phase();
        if self.glow.1 != phase {
            self.glow = (self.glow.1, phase);
        }
        let height = if bar && self.caption().is_none() {
            BAR_HEIGHT - CAPTION_HEIGHT
        } else if bar {
            BAR_HEIGHT
        } else if self.shows_said() {
            VOICE_HEIGHT + SAID_HEIGHT
        } else {
            VOICE_HEIGHT
        };
        // The first time the window is known, put it back where the user left it.
        let mut restore = None;
        if self.hwnd.is_none() {
            self.hwnd = hwnd_of(window);
            restore = self.places.bar.filter(|_| self.hwnd.is_some());
        }
        if self.height != height || restore.is_some() {
            self.height = height;
            if let Some(hwnd) = self.hwnd {
                shape(hwnd, height, restore, cx);
            }
        }
        // The other surface starts without a close mark.
        if self.bar != bar {
            self.bar = bar;
            self.close = Close::default();
        }
        // Decoded once, ahead of the first listen, so that does not start blank.
        let _ = self.sheet.clone().use_render_image(window, cx);
        let content = div().w_full();
        let content = if bar {
            content.child(self.render_bar(cx))
        } else {
            content.child(self.render_voice(cx))
        };
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .p(px(GAP))
            .text_color(cx.theme().popover_foreground)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Paths;
    use gpui_kit::{
        Bounds, TestAppContext, WindowBounds, WindowOptions, px, size, test::TestWindowExt,
    };

    fn live(stage: &str) -> Event {
        Event::Progress(Progress {
            stage: Some(stage.into()),
            agent: Some("agy".into()),
            mode: Some("standard".into()),
            ..Default::default()
        })
    }

    fn offline() -> Event {
        Event::Progress(Progress {
            stage: Some("offline".into()),
            error: Some("Lost connection.".into()),
            ..Default::default()
        })
    }

    #[gpui_kit::test]
    async fn the_widget_shows_status_replies_and_takes_commands(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            theme(cx);
            // Measure things where they come to rest.
            cx.set_reduce_motion(true);
        });
        // Nothing here exists, so commands only reach the engine and fail there.
        let nowhere = std::env::temp_dir().join("lucius-widget-nowhere");
        let engine = Engine::new(
            Paths {
                root: nowhere.clone(),
                binary: nowhere.join("lucius.exe"),
                config: nowhere.join("lucius.toml"),
                workspace: nowhere.clone(),
                python: nowhere.join("python.exe"),
                speech_script: nowhere.join("speech.py"),
                claude_settings: nowhere.join("settings.json"),
            },
            |_| {},
        );
        // The engine answers from its own threads. The test feeds events by hand instead.
        let (events, _dropped) = futures::channel::mpsc::unbounded();
        let (_keep, inbox) = futures::channel::mpsc::unbounded();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                Default::default(),
                size(px(WIDTH), px(HEIGHT)),
            ))),
            ..Default::default()
        };
        let (window, widget) = cx
            .update(|cx| {
                gpui_kit::open_window(options, cx, |window, cx| {
                    cx.new(|cx| Widget::new(engine, events, inbox, window, cx))
                })
            })
            .await
            .unwrap();
        let feed = |event, cx: &mut TestAppContext| {
            cx.update(|cx| widget.update(cx, |widget, cx| widget.on_event(event, cx)));
            cx.run_until_parked();
        };
        // The card grows with its text, then stops and scrolls.
        let tall = |text: String, cx: &mut TestAppContext| {
            let card = Card {
                phrase: text.into(),
                notice: "".into(),
            };
            cx.update(|cx| window.update(cx, |_, window, cx| card.height(window, cx)))
                .unwrap()
        };
        let one = tall("Done".into(), cx);
        assert_eq!(one, CARD_HEAD + PHRASE_LINE + CARD_FOOT);
        assert_eq!(tall("Done\nDone".into(), cx), one + PHRASE_LINE);
        assert!(tall("word ".repeat(30), cx) > one + PHRASE_LINE);
        assert_eq!(tall("word ".repeat(600), cx), CARD_MAX);
        // The reply lives in a window of its own.
        let card = |cx: &mut TestAppContext| {
            cx.update(|cx| {
                widget
                    .read(cx)
                    .card_window
                    .as_ref()
                    .map(|(window, _)| *window)
            })
        };
        // Subscriptions run when an update ends, so each user action is its own update.
        let act = |cx: &mut TestAppContext, action: &dyn Fn(&mut Window, &mut App)| {
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                action(window, cx);
            })
            .unwrap();
            cx.run_until_parked();
        };
        let label = |id: &'static str, cx: &mut TestAppContext| {
            let window = if id == "reply" { card(cx)? } else { window };
            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                let label = window.try_find(id)?.label().map(str::to_owned);
                Some(label.unwrap_or_default())
            })
            .unwrap()
        };
        let session = |cx: &mut TestAppContext| cx.update(|cx| widget.read(cx).session);
        let dismiss_card = |cx: &mut TestAppContext| {
            let shown = card(cx).expect("a card");
            // No mark until the card itself is pressed.
            cx.update_window(shown, |_, window, cx| {
                window.render_frame(cx);
                assert!(window.try_find("dismiss").is_none());
                window.click("reply", cx);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(shown, |_, window, cx| {
                window.render_frame(cx);
                window.click("dismiss", cx);
            })
            .unwrap();
            cx.run_until_parked();
        };

        // GPUI reports focus only in the active window, as a real click makes it.
        act(cx, &|window, _| window.activate_window());
        feed(live("ready"), cx);
        // Nothing to say, so no caption.
        assert_eq!(label("status", cx), None);
        // Everything fits inside the bar.
        let height = |cx: &mut TestAppContext| cx.update(|cx| widget.read(cx).height);
        assert_eq!(height(cx), BAR_HEIGHT - CAPTION_HEIGHT);
        act(cx, &|window, cx| {
            assert!(window.try_find("close").is_none());
            window.click("command", cx);
        });
        act(cx, &|window, _| {
            for id in ["command", "mic", "close"] {
                let bounds = window.find(id).bounds();
                assert!(bounds.size.width > px(0.), "{id}");
                assert!(
                    bounds.right() <= px(WIDTH)
                        && bounds.bottom() <= px(BAR_HEIGHT - CAPTION_HEIGHT),
                    "{id}"
                );
            }
        });

        // The mark outlives a short absence of the pointer, not a long one.
        cx.update(|cx| {
            widget.update(cx, |widget, _| {
                let close = &mut widget.close;
                for _ in 1..MISSES {
                    assert!(!close.look(false));
                }
                assert!(!close.look(true));
                for _ in 1..MISSES {
                    assert!(!close.look(false));
                }
                assert!(close.look(false));
                assert_eq!(close.shown, Some(false));
            })
        });
        // A report from the same place keeps the mark, a new place is a drag.
        cx.update(|cx| {
            widget.update(cx, |widget, _| {
                let (here, there) = (Point::default(), Point::new(px(1.), px(0.)));
                widget.close.press();
                widget.close.at = None;
                assert!(!widget.close.moved(here));
                assert!(!widget.close.moved(here));
                assert!(widget.close.moved(there));
            })
        });
        // A hidden mark is only a picture.
        act(cx, &|window, _| assert!(window.try_find("close").is_none()));

        // A repeated status changes nothing, and a new connection clears the lost one's error.
        let Event::Progress(same) = live("ready") else {
            unreachable!()
        };
        assert!(!cx.update(|cx| widget.update(cx, |widget, _| widget.on_progress(same))));
        feed(offline(), cx);
        assert_eq!(label("reply", cx).unwrap(), "\nLost connection.");
        feed(live("ready"), cx);
        assert_eq!(label("reply", cx), None);

        // Type a command and send it.
        act(cx, &|window, cx| {
            window.click("command", cx);
            window.input("buka kalkulator", cx);
        });
        act(cx, &|window, cx| window.press("enter", cx));
        assert_eq!(session(cx), Session::Running);
        assert_eq!(label("status", cx).unwrap(), "Thinking");
        // The command is shown apart, never as a reply.
        assert_eq!(label("said", cx).unwrap(), "buka kalkulator");
        assert_eq!(label("reply", cx), None);
        assert_eq!(height(cx), VOICE_HEIGHT + SAID_HEIGHT);
        cx.update(|cx| {
            widget.update(cx, |widget, cx| {
                widget.on_event(
                    Event::Progress(Progress {
                        said: Some("buka kalkulator".into()),
                        ..Default::default()
                    }),
                    cx,
                )
            })
        });
        assert_eq!(label("reply", cx), None);
        feed(live("observing"), cx);
        assert_eq!(label("status", cx).unwrap(), "Looking");
        assert_eq!(cx.update(|cx| widget.read(cx).phase()), Phase::Acting);
        let answer = "buka kalkulator\nApplication opened\nDone";
        feed(Event::Reply(Ok(answer.into())), cx);
        assert_eq!(label("reply", cx).unwrap(), "Application opened\nDone");
        assert_eq!(label("status", cx).unwrap(), "Done");
        assert_eq!(height(cx), VOICE_HEIGHT + SAID_HEIGHT);

        // Typing instead closes the card, Escape drops the draft.
        act(cx, &|window, cx| window.click("type", cx));
        assert_eq!(label("reply", cx), None);
        act(cx, &|window, cx| window.input("batal", cx));
        act(cx, &|window, _| {
            assert_eq!(window.find("command").value(), Some("batal"));
        });
        act(cx, &|window, cx| window.press("escape", cx));
        act(cx, &|window, _| {
            assert_eq!(window.find("command").value().unwrap_or_default(), "");
        });

        // The next status poll finds the run over.
        feed(live("ready"), cx);

        // The card goes away with its button or Escape, back to the bar.
        for dismiss in ["dismiss", "escape"] {
            feed(Event::Reply(Ok("word ".repeat(400))), cx);
            assert!(label("reply", cx).is_some());
            if dismiss == "escape" {
                act(cx, &|window, cx| window.press("escape", cx));
            } else {
                dismiss_card(cx);
            }
            assert_eq!(label("reply", cx), None, "{dismiss}");
            assert_eq!(height(cx), BAR_HEIGHT - CAPTION_HEIGHT);
        }

        // A follow-up heard before the interrupted command answered runs after it.
        cx.update(|cx| widget.update(cx, |widget, cx| widget.send("a".into(), cx)));
        feed(Event::FollowUp("b".into()), cx);
        feed(Event::Reply(Err("Cancelled.".into())), cx);
        assert_eq!(session(cx), Session::Running);
        feed(Event::Reply(Err("Cancelled.".into())), cx);
        assert_eq!(session(cx), Session::Idle);
        assert_eq!(label("status", cx).unwrap(), "Stopped");

        // One click turns listening on. It resumes after success, failure and cancel.
        let recording = |cx: &mut TestAppContext| cx.update(|cx| widget.read(cx).recording);
        act(cx, &|window, cx| window.press("escape", cx));
        act(cx, &|window, cx| window.click("mic", cx));
        assert_eq!(session(cx), Session::Starting);
        for reply in [
            Ok("buka kalkulator\nDone".to_owned()),
            Err("Command failed".to_owned()),
            Err("Cancelled.".to_owned()),
        ] {
            let id = recording(cx);
            feed(Event::Listening(id), cx);
            assert_eq!(session(cx), Session::Listening);
            // Ignored noise and a dropped clip redraw nothing.
            let redraws = std::rc::Rc::new(std::cell::Cell::new(0));
            let watch = cx.update(|cx| {
                let redraws = redraws.clone();
                cx.observe(&widget, move |_, _| redraws.set(redraws.get() + 1))
            });
            for level in [0.22, 0.26, 0.2, 0.24, 0.] {
                feed(Event::Level(id, level), cx);
            }
            assert_eq!(redraws.get(), 0);
            drop(watch);
            assert_eq!(label("status", cx).unwrap(), "Listening");
            assert_eq!(label("mic", cx).unwrap(), "Stop listening");
            feed(Event::Heard(id, Ok("buka kalkulator".into())), cx);
            assert_eq!(session(cx), Session::Running);
            assert_eq!(label("status", cx).unwrap(), "Thinking");
            // The same recording cannot send twice.
            feed(Event::Heard(id, Ok("lagi".into())), cx);
            let shown = match &reply {
                Ok(_) => "Done\n".to_owned(),
                Err(error) => format!("\n{error}"),
            };
            feed(Event::Reply(reply), cx);
            assert_eq!(session(cx), Session::Starting);
            assert_eq!(label("reply", cx).unwrap(), shown, "the answer stays");
        }

        // Typing works meanwhile and keeps listening on.
        feed(Event::Listening(recording(cx)), cx);
        dismiss_card(cx);
        assert_eq!(label("reply", cx), None);
        assert_eq!(height(cx), VOICE_HEIGHT);
        act(cx, &|window, _| {
            assert!(window.find("mic").bounds().right() <= px(WIDTH));
        });
        act(cx, &|window, cx| window.click("type", cx));
        act(cx, &|window, cx| window.input("simpan", cx));
        assert_eq!(session(cx), Session::Listening);
        assert_eq!(label("status", cx).unwrap(), "Listening");
        let before = recording(cx);
        act(cx, &|window, cx| window.press("enter", cx));
        assert_eq!(session(cx), Session::Running);
        feed(Event::Heard(before, Ok("telat".into())), cx);
        feed(Event::Reply(Ok("simpan\nOK".into())), cx);
        assert_eq!(label("reply", cx).unwrap(), "OK\n");
        assert_eq!(session(cx), Session::Starting);

        // A second click, Escape and a broken mic or recognizer turn it off.
        for off in ["mic", "escape", "failure"] {
            feed(Event::Listening(recording(cx)), cx);
            assert_eq!(session(cx), Session::Listening, "{off}");
            let id = recording(cx);
            match off {
                "mic" => act(cx, &|window, cx| window.click("mic", cx)),
                "escape" => act(cx, &|window, cx| window.press("escape", cx)),
                _ => {
                    feed(Event::Heard(id, Err("Microphone disconnected.".into())), cx);
                    assert_eq!(label("reply", cx).unwrap(), "\nMicrophone disconnected.");
                }
            }
            assert_eq!(session(cx), Session::Idle, "{off}");
            feed(Event::Heard(id, Ok("telat".into())), cx);
            assert_eq!(session(cx), Session::Idle, "{off}");
            // It stays off after the next command.
            cx.update(|cx| widget.update(cx, |widget, cx| widget.send("a".into(), cx)));
            feed(Event::Reply(Ok("a".into())), cx);
            assert_eq!(session(cx), Session::Idle, "{off}");
            act(cx, &|window, cx| window.press("escape", cx));
            act(cx, &|window, cx| window.click("mic", cx));
        }
    }

    #[test]
    fn the_card_sits_beside_the_mouse_inside_the_screen_and_off_the_dock() {
        let work = [0, 0, 1920, 1040];
        let dock = [780, 18, 1140, 156];
        let size = (440, 200);
        let at = |x, y| place([x, y, x, y], work, dock, size);
        assert_eq!(at(100, 300), (124, 300));
        // No room on the right or below: it flips left and up, off the taskbar.
        assert_eq!(at(1900, 990), (1436, 790));
        // A mouse on the taskbar still leaves a margin above it.
        assert_eq!(at(100, 1070), (124, 816));
        // Beside the mouse would cover the dock, so it goes beside the dock, not under it.
        assert_eq!(at(800, 40), (1164, 40));
        // No room on either side of the dock.
        let narrow = [0, 0, 700, 1040];
        let middle = [170, 18, 530, 156];
        assert_eq!(place([200, 40, 200, 40], narrow, middle, size), (224, 180));
        // A target rectangle instead of the mouse.
        assert_eq!(place([200, 500, 600, 700], work, dock, size), (624, 500));
    }

    #[test]
    fn dragged_places_survive_a_round_trip_and_a_damaged_file() {
        let places = Places {
            bar: Some((-1200, 40)),
            card: None,
        };
        assert_eq!(Places::parse(&places.text()), places);
        for bad in [
            "",
            "{",
            r#"{"bar":[1],"card":["a",2]}"#,
            r#"{"bar":[1e12,2]}"#,
        ] {
            assert_eq!(Places::parse(bad), Places::default(), "{bad}");
        }
    }

    #[test]
    fn room_noise_stays_below_the_voice_threshold() {
        let mut floor = None;
        let mut shown = |level| above_noise(&mut floor, level);
        for noise in [0.0, 0.22, 0.25, 0.19, 0.27, 0.21, 0.26] {
            assert_eq!(shown(noise), 0., "{noise}");
        }
        assert!(shown(0.7) > 0.5);
        assert_eq!(shown(0.24), 0.);
    }

    #[test]
    fn the_listening_sheet_is_a_square_of_whole_frames() {
        // Width and height from the PNG header.
        let side = |at: usize| u32::from_be_bytes(SHEET[at..at + 4].try_into().unwrap());
        assert_eq!(side(16), side(20));
        assert_eq!(side(16) as usize % COLUMNS, 0);
    }

    #[test]
    fn the_glow_is_a_complete_svg() {
        let svg = String::from_utf8(glow(Phase::TINTS[0]).bytes().to_vec()).unwrap();
        assert!(svg.contains("#7fa8ff"));
        assert!(svg.ends_with("</svg>"));
    }

    #[test]
    fn every_known_stage_has_a_label() {
        assert_eq!(stage_label("observing"), "Reading screen…");
        assert_eq!(stage_label("something new"), "Processing…");
    }
}
