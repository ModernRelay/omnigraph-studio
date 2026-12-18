//! How the panel is drawn, on Studio's design system: the person's message as a soft pill at
//! the right; each turn of the agent as a timeline (`ds::timeline`) under a "worked for" line,
//! its phases on the tile of their main kind of work and the agent's working mark
//! (`ds::working_mark`) while they run; the reply as markdown; and at the foot a floating card
//! (`ds::floating_card`) over a fade, with the approval (`ds::request_card`) or the question
//! card above it and the context gauge (`ds::gauge_ring`) under it. Its title and its Demo and
//! New buttons are in the dock's own title line; the sessions are a panel of their own.

use std::time::Instant;

use agent_provider::{Access, Answer, Decision, PROVIDERS, ProviderId, ToolKind};
use std::cell::Cell;
use std::rc::Rc;

use crate::inspect::{Inspection, inspect};

/// An item's icon by its design-system name, or a dash for a name this build does not draw, so
/// a saved or recorded item never draws a missing icon.
fn item_icon(name: &str) -> IconName {
    ds::icon::named(name).unwrap_or(IconName::Dash)
}
use gpui::{
    AnyElement, App, Context, IntoElement, ParentElement, Pixels, Render, SharedString, Styled,
    TextRun, Window, canvas, div, list, prelude::*, px, relative,
};
use markdown::{Markdown, MarkdownElement, MarkdownFont, MarkdownStyle};
use studio_actions::agent_chat::{
    Allow, AnswerQuestion, Deny, PickWorkingFolder, PlayDemo, Send, SkipQuestion, Stop,
    ToggleApprovalDetails,
};
use studio_theme::agent::{Ink, Tile, code_font, ink};
use studio_ui::ds::{self, Tipped as _, Variant, radii, size, space, surface, text, timeline};
use studio_ui::motion as studio_motion;
use ui::Disableable as _;
use ui::{Clickable as _, Color, Icon, IconName, LabelCommon as _, PopoverMenu, h_flex, v_flex};

use crate::conversation::{EntryKind, Fold, Item, Phase, Step, ToolCall, ToolStatus, Trace};
use crate::launch::ChipKind;
use crate::looking::SHARED_ABOUT;
use crate::motion::{self, Disclosure, LINE, arrival};
use crate::panel::{AgentChatPanel, DETAIL_LINES, Face, TileKey};
use gpui::Focusable as _;

/// A provider's mark, as Zed draws it.
pub(crate) fn provider_icon(provider: ProviderId) -> IconName {
    match provider {
        ProviderId::ClaudeCode => IconName::AiClaude,
        ProviderId::Codex => IconName::AiOpenAi,
    }
}

/// A provider's tile: its own colour behind its mark.
fn provider_tile(provider: ProviderId) -> Tile {
    match provider {
        ProviderId::ClaudeCode => Tile::Claude,
        ProviderId::Codex => Tile::Codex,
    }
}

/// A provider's mark in its own colour, for a row or a pill.
pub(crate) fn provider_mark(provider: ProviderId, cx: &App) -> ui::Icon {
    let face = studio_theme::agent::tile(provider_tile(provider), cx);
    ds::icon::lead(provider_icon(provider)).color(Color::Custom(face.bottom))
}

/// A white mark on a tile.
fn tile_mark(icon: IconName, tile: Tile, cx: &App) -> ui::Icon {
    ds::icon::meta(icon).color(Color::Custom(timeline::tile_ink(tile, cx)))
}

/// A model's name as a person reads it: "claude-opus-5-5" is "Opus 5.5".
pub(crate) fn model_name(model: Option<&str>) -> Option<String> {
    let model = model?.trim();
    if model.is_empty() {
        return None;
    }
    let parts: Vec<&str> = model.split('-').collect();
    // A family that is empty (`claude-`) has no name to make: the model's own string is shown.
    if parts.first() == Some(&"claude")
        && let Some(family) = parts.get(1).filter(|family| !family.is_empty())
    {
        // Capitalized by character, not by byte: a family may begin with any letter (`β`).
        let mut letters = family.chars();
        let mut name: String = letters
            .next()
            .map(|first| first.to_uppercase().chain(letters).collect())
            .unwrap_or_default();
        let version: Vec<&str> = parts[2..]
            .iter()
            .copied()
            .take_while(|part| part.chars().all(|c| c.is_ascii_digit()))
            .collect();
        if !version.is_empty() {
            name.push(' ');
            name.push_str(&version.join("."));
        }
        return Some(name);
    }
    Some(model.replace("gpt", "GPT").replace("-codex", " Codex"))
}

/// "Opus 5.5 working for 7s", or "worked for 2m 5s" once done.
///
/// Ported from hardbeat920/monocode `crates/monocode-gpui/src/transcript.rs` `work_title` @ 09d0443
/// (MIT).
fn work_title(model: Option<&str>, seconds: u64, live: bool) -> String {
    let verb = match (live, model.is_some()) {
        (true, true) => "working",
        (true, false) => "Working",
        (false, true) => "worked",
        (false, false) => "Worked",
    };
    let title = model.map_or_else(|| verb.to_owned(), |model| format!("{model} {verb}"));
    let seconds = seconds.max(1);
    let duration = if seconds < 60 {
        format!("{seconds}s")
    } else if seconds.is_multiple_of(60) {
        format!("{}m", seconds / 60)
    } else {
        format!("{}m {}s", seconds / 60, seconds % 60)
    };
    format!("{title} for {duration}")
}

/// Markdown in a reply: the body size on an airy line in the prose ink, headings at the
/// heading size in the heading weight, inline code on a soft chip, code blocks in a soft box.
fn reply_style(window: &Window, cx: &App) -> MarkdownStyle {
    let mut style = MarkdownStyle::themed(MarkdownFont::Agent, window, cx);
    style.base_text_style.font_size = text::body_size(cx).into();
    style.base_text_style.line_height = relative(1.65);
    style.base_text_style.color = ink(Ink::Prose, cx);
    style.inline_code.background_color = Some(ink(Ink::Fill, cx));
    style.inline_code.color = Some(ink(Ink::Strong, cx));
    style.inline_code.font_size = Some(text::meta_size(cx).into());
    let heading = gpui::TextStyleRefinement {
        font_size: Some(text::heading_size(cx).into()),
        font_weight: Some(text::weight::HEADING),
        color: Some(ink(Ink::Strong, cx)),
        ..Default::default()
    };
    let minor = gpui::TextStyleRefinement {
        font_size: Some(text::body_size(cx).into()),
        ..heading.clone()
    };
    style.heading_level_styles = Some(markdown::HeadingLevelStyles {
        h1: Some(heading.clone()),
        h2: Some(heading),
        h3: Some(minor.clone()),
        h4: Some(minor.clone()),
        h5: Some(minor.clone()),
        h6: Some(minor),
    });
    style.code_block.background = Some(ink(Ink::Fill, cx).into());
    style.code_block.border_color = Some(ink(Ink::Edge, cx));
    style
}

/// What the approval card in front shows, made once for it: its inspection, and its document
/// ready to draw, if it has one.
#[derive(Clone)]
pub(crate) struct Inspected {
    inspection: Rc<Inspection>,
    document: Option<gpui::Entity<Markdown>>,
}

/// What the approval card draws of the approval in front, besides its inspection.
struct Front {
    id: agent_provider::InteractionId,
    title: String,
    reason: Option<String>,
}

/// A length set as an element is laid out, read by what is drawn after it or next frame.
type Measured = Rc<Cell<Option<Pixels>>>;

/// How many lines of what an approval authorizes show before the rest is folded, and how
/// tall the opened whole may grow before it scrolls.
const SHELF_LINES: usize = 12;
const SHELF_HEIGHT: f32 = 320.;

/// A note's text without markdown's marks: it is read as a line, not a document.
fn plain(text: &str) -> String {
    text.replace("**", "").replace('`', "")
}

/// The view as a shell around its two parts, each a cached view of its own
/// ([`crate::panel::Part`], `docs/drawing.md`): the transcript, laid out only when what it
/// shows changes, and what is under it (the approval, the composer, the question and the
/// footer), the composer's field among them. A key typed in the composer draws the part around
/// it and not the transcript; a word streaming into the transcript draws it and not the
/// composer.
impl Render for AgentChatPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let transcript = gpui::AnyView::from(self.transcript.clone())
            .cached(gpui::StyleRefinement::default().size_full());
        // The part under the transcript is as tall as its content: it is cached at the height it
        // measured itself at, and drawn uncached until it has (`render_under`).
        let under = match self.under_height.get() {
            Some(height) => gpui::AnyView::from(self.under.clone())
                .cached(
                    gpui::StyleRefinement::default()
                        .w_full()
                        .h(height)
                        .flex_none(),
                )
                .into_any_element(),
            None => div()
                .w_full()
                .flex_none()
                .child(self.under.clone())
                .into_any_element(),
        };
        // The view's height bounds the part under the transcript, which is drawn again when it
        // changes: a cached part keeps its own height whatever its surroundings.
        let (room, part) = (self.room.clone(), self.under.clone());
        let measure = canvas(
            move |bounds, window, _| {
                if room.get() != Some(bounds.size.height) {
                    room.set(Some(bounds.size.height));
                    window.on_next_frame(move |_, cx| part.update(cx, |_, cx| cx.notify()));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        v_flex()
            .debug_selector(|| "agent-chat-view".into())
            .relative()
            .key_context("AgentChat")
            .track_focus(&self.focus)
            // The view's keys act on its own session, the dock's or a tab's, before the
            // workspace hands them to the dock's.
            .on_action(cx.listener(Self::send))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(Self::allow))
            .on_action(cx.listener(Self::deny))
            .on_action(cx.listener(Self::toggle_approval_details))
            .on_action(cx.listener(Self::choose_option))
            .on_action(cx.listener(Self::answer_question))
            .on_action(cx.listener(Self::skip_question))
            .on_action(cx.listener(Self::pick_working_folder))
            .size_full()
            .bg(surface::document(cx))
            .child(div().flex_1().min_h_0().child(transcript))
            .child(under)
            .child(measure)
    }
}

impl AgentChatPanel {
    /// The transcript part: the conversation's rows, or the empty state, with the jump to the
    /// end over it.
    pub(crate) fn render_transcript(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = studio_motion::now(cx);
        let (moving, empty) = {
            let conversation = self.conversation(cx);
            (conversation.moving(now), conversation.entries.is_empty())
        };
        for index in &moving {
            self.list.remeasure_items(*index..*index + 1);
        }
        // The tiles start to move as their rows are built, which the list does as it lays
        // itself out, after this.
        let rows_moving = !moving.is_empty();
        let frames = self.frames_while(
            move |view, now| rows_moving || view.tiles_moving(now),
            now,
            cx,
        );
        self.ensure_pulse(cx);

        let body = if empty {
            self.render_empty(cx).into_any_element()
        } else {
            list(
                self.list.clone(),
                cx.processor(|this, index, window, cx| this.render_row(index, window, cx)),
            )
            .size_full()
            .into_any_element()
        };
        let show_jump = !empty
            && !self.list.is_following_tail()
            && self.list.max_offset_for_scrollbar().y > px(size::HAIRLINE);
        let measured = self.list_width.clone();
        div()
            .relative()
            .size_full()
            .child(body)
            .child(
                canvas(
                    move |bounds, _, _| measured.set(Some(bounds.size.width)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(ds::bottom_fade(cx))
            .when(show_jump, |area| area.child(self.render_jump(cx)))
            .child(frames)
            .into_any_element()
    }

    /// Asks for the next frame of the part being drawn while `moving` says that something in
    /// it moves, looked at once the part's content has been built and laid out: a card, a
    /// tile or the send button starts its motion as it is drawn (a row as the list lays it
    /// out), so a look taken before then misses the motion just started, and its first frame,
    /// cached, stays (fourth review of #235, finding 1). It goes last among the part's
    /// children, whose prepaint comes after every other's. An animation frame draws the part
    /// it is asked from.
    fn frames_while(
        &self,
        moving: impl Fn(&Self, Instant) -> bool + 'static,
        now: Instant,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.entity().downgrade();
        let animate = studio_motion::enabled(cx);
        canvas(
            move |_, window, cx| {
                if animate
                    && view
                        .upgrade()
                        .is_some_and(|view| moving(view.read(cx), now))
                {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_0()
        .into_any_element()
    }

    /// The part under the transcript: the approval in front, the composer or the question
    /// over it, and the footer. It measures its own height, which the shell caches it at; when
    /// its content grows or shrinks, the next frame gives it the new height, and until then it
    /// stands on the transcript's foot, as the composer grows upward anyway.
    pub(crate) fn render_under(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = studio_motion::now(cx);
        let (asked, waiting) = {
            let conversation = self.conversation(cx);
            (
                conversation
                    .question
                    .as_ref()
                    .map(|(question, _)| question.id.clone()),
                !conversation.approvals.is_empty(),
            )
        };
        // The card, the approval and the send button start to move as they are drawn, below.
        let frames = self.frames_while(
            move |view, now| {
                view.shelf_moving(waiting, now) || view.send_moving(now) || view.card_moving(now)
            },
            now,
            cx,
        );
        // A question takes the focus when it is asked, and only from the view the person is
        // in: a session shown twice asks once, and a draw never takes the focus back from where
        // the person moved it (finding 12 of PR #232's review).
        if asked != self.question_seen {
            let here = self.focus.contains_focused(window, cx)
                || self.composer.focus_handle(cx).contains_focused(window, cx);
            if asked.is_some() && here {
                window.focus(&self.question_focus, cx);
            }
            self.question_seen = asked;
        }
        let height = self.under_height.clone();
        let (composer_foot, below) = (Rc::new(Cell::new(None)), self.below_composer.clone());
        let (details, beside) = (Rc::new(Cell::new(None)), self.beside_details.clone());
        let content = self.render_bottom(now, (&composer_foot, &details), window, cx);
        v_flex()
            .size_full()
            .justify_end()
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_none()
                    .child(content)
                    .child(self.foot.element())
                    .child(
                        canvas(
                            move |bounds, window, _| {
                                let measured = bounds.size.height;
                                // What bounds the interactions by the view's height (fourth review
                                // of #235, finding 5), next frame when it changed: how far under the
                                // composer's foot the part ends, and how tall it is beside an
                                // approval's details.
                                let under_composer = composer_foot
                                    .get()
                                    .map(|foot: Pixels| bounds.bottom() - foot);
                                let rest = details.get().map(|details: Pixels| measured - details);
                                for (held, now) in [(&below, under_composer), (&beside, rest)] {
                                    if now.is_some() && held.get() != now {
                                        held.set(now);
                                        window.request_animation_frame();
                                    }
                                }
                                if height.get() != Some(measured) {
                                    height.set(Some(measured));
                                    // The shell lays the part out at its new height next frame.
                                    window.request_animation_frame();
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    ),
            )
            .child(frames)
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let provider = self.provider(cx);
        let info = provider.info();
        // What the agent can reach, in its provider's words for the access it would run with
        // (second review of PR #232): never more reassuring than its policy row.
        let live = self.live.read(cx);
        // With no agent found on this computer, the panel says so and offers the demo.
        if !live.demo && crate::found::none_usable(cx) {
            return ds::empty_state(IconName::Warning, "No agent found")
                .child(
                    div()
                        .max_w(px(size::FIELD_WIDE))
                        .text_center()
                        .child(text::muted(none_found())),
                )
                .child(
                    ds::button("agent-look-again", "Look again")
                        .variant(Variant::Outline)
                        .start_icon(Icon::new(IconName::RotateCw))
                        .on_click(|_, _, cx| crate::found::look(true, cx)),
                )
                .child(
                    ds::button("agent-play-demo", "Play the demo")
                        .variant(Variant::Outline)
                        .start_icon(Icon::new(IconName::PlayFilled))
                        .on_click(|_, window, cx| window.dispatch_action(Box::new(PlayDemo), cx)),
                );
        }
        let reach = crate::launch::reach(
            provider,
            live.shown_access(),
            live.demo,
            live.shown_control(cx),
        );
        let open = self.reach_open;
        ds::empty_state(provider_icon(provider), info.label)
            .child(
                v_flex()
                    .max_w(px(size::FIELD_WIDE))
                    .items_center()
                    .gap(px(space::XS))
                    .text_center()
                    .child(text::muted(reach.lead))
                    // The rest of what it can reach, behind the one Details disclosure Studio
                    // draws (spec 056, text pass of 2026-12-18).
                    .when_some(reach.details, |lead, details| {
                        lead.child(
                            ds::details_toggle("agent-reach-details-toggle", open, cx).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.reach_open = !this.reach_open;
                                    // The empty state is in the transcript, which is cached.
                                    this.transcript.update(cx, |_, cx| cx.notify());
                                }),
                            ),
                        )
                        .when(open, |lead| {
                            lead.child(
                                div()
                                    .debug_selector(|| "agent-reach-details".into())
                                    .child(text::muted(details)),
                            )
                        })
                    }),
            )
            .child(
                ds::button("agent-play-demo", "Play the demo")
                    .variant(Variant::Outline)
                    .start_icon(Icon::new(IconName::PlayFilled))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(PlayDemo), cx)),
            )
    }

    pub(crate) fn render_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.built_row();
        let now = studio_motion::now(cx);
        let animate = studio_motion::enabled(cx);
        let live = self.live.clone();
        let live = live.read(cx);
        let Some(entry) = live.conversation.entries.get(index) else {
            return div().into_any_element();
        };
        let appeared = entry.appeared;
        let first = index == 0;
        let (content, top, rise): (AnyElement, f32, f32) = match &entry.kind {
            EntryKind::User { text, shared } => (
                self.render_prompt(text, shared.as_deref(), cx)
                    .into_any_element(),
                if first { space::LG } else { space::XXL },
                space::LG,
            ),
            EntryKind::Trace(trace) => (
                self.render_trace(index, trace, now, window, cx),
                space::LG,
                0.,
            ),
            EntryKind::Reply(reply) => {
                if reply.shown.is_empty() {
                    return div().into_any_element();
                }
                (self.render_reply(index, window, cx), space::LG, space::MD)
            }
            EntryKind::Notice { text, error } => (
                if *error {
                    text::error(text.clone()).into_any_element()
                } else {
                    text::muted(text.clone()).into_any_element()
                },
                space::LG,
                0.,
            ),
        };
        let shown = if animate && rise > 0. {
            arrival(appeared, now)
        } else {
            1.
        };
        let last = index + 1 == live.conversation.entries.len();
        div()
            .w_full()
            .px(px(space::XL))
            .pt(px(top))
            .when(last, |row| row.pb(px(size::BOTTOM_FADE)))
            .text_size(text::body_size(cx))
            .child(
                div()
                    .relative()
                    .top(px(rise * (1. - shown)))
                    .opacity(shown)
                    .child(content),
            )
            .into_any_element()
    }

    /// The person's message: at the right on a soft fill; a pill while it is one line, a
    /// card's corner once it wraps (square with square corners). Under it, when Studio shared
    /// what the person was looking at with it, a chip that says what (spec 056).
    fn render_prompt(&self, text: &str, shared: Option<&str>, cx: &App) -> impl IntoElement {
        v_flex()
            .w_full()
            .child(self.render_bubble(text, cx))
            .when_some(shared, |column, shared| {
                column.child(
                    h_flex().w_full().justify_end().pt(px(space::XS)).child(
                        div()
                            .id("agent-shared")
                            .debug_selector(|| "agent-shared".into())
                            .child(ds::meta(IconName::Eye, shared.to_owned()))
                            .tip(ds::tooltip(SHARED_ABOUT).clear_of(&self.foot)),
                    ),
                )
            })
    }

    fn render_bubble(&self, text: &str, cx: &App) -> impl IntoElement {
        let fill = ink(Ink::Edge, cx);
        let corner = radii(cx).md;
        h_flex()
            .w_full()
            .justify_end()
            .pl(px(space::XXXL + space::XXL))
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .max_w(relative(0.9))
                    .px(px(space::LG))
                    .py(px(space::MD))
                    .line_height(relative(1.45))
                    .text_color(ink(Ink::Strong, cx))
                    .child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                let single = bounds.size.height
                                    <= px(2. * space::MD + size::ICON_TILE + space::XS);
                                let radius = if corner > 0. && single {
                                    f32::from(bounds.size.height) * 0.5
                                } else {
                                    corner
                                };
                                window
                                    .paint_quad(gpui::fill(bounds, fill).corner_radii(px(radius)));
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    )
                    .child(div().relative().child(text.to_owned())),
            )
    }

    fn render_reply(&self, index: usize, window: &Window, cx: &App) -> AnyElement {
        match self.live.read(cx).markdown.get(&index) {
            Some(markdown) => div()
                .w_full()
                .child(MarkdownElement::new(
                    markdown.clone(),
                    reply_style(window, cx),
                ))
                .into_any_element(),
            None => div().into_any_element(),
        }
    }

    /// A turn's trace: its line ("Opus 5.5 working for 7s") on the agent's tile, and its steps
    /// on the timeline's rail while it is open.
    fn render_trace(
        &self,
        index: usize,
        trace: &Trace,
        now: Instant,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let animate = studio_motion::enabled(cx);
        let live = trace.is_live();
        let open = trace.open.shown(now, animate);
        let expandable = !live;
        let model = model_name(
            trace
                .model
                .as_deref()
                .or(self.conversation(cx).model.as_deref()),
        );
        let title = work_title(model.as_deref(), trace.seconds(now), live);
        let key = TileKey::Trace(index);
        let provider = self.provider(cx);
        let face = provider_tile(provider);
        let morph = self.tile_morph(key, trace.open.is_open() && expandable, now, animate);
        let tile = timeline::tile_morph(
            face,
            tile_mark(provider_icon(provider), face, cx).into_any_element(),
            ds::icon::chevron(open, timeline::tile_ink(face, cx)).into_any_element(),
            morph,
            cx,
        );
        let label: AnyElement = if live && animate {
            let elapsed = now.saturating_duration_since(trace.started).as_secs_f32();
            motion::shimmer(title.into(), elapsed, cx)
        } else {
            text::muted(title)
                .single_line()
                .truncate()
                .into_any_element()
        };
        let hover = ink(Ink::Strong, cx);
        let heading = h_flex()
            .id(("agent-work", index))
            .relative()
            .w_full()
            .gap(px(space::MD))
            .py(px(space::XS))
            .line_height(px(LINE))
            .text_color(Color::Muted.color(cx))
            .child(tile)
            .child(div().min_w_0().flex_1().overflow_hidden().child(label))
            .when(open > 0. && !trace.steps.is_empty(), |heading| {
                heading.child(timeline::rail_from_heading(cx))
            })
            .when(expandable, |heading| {
                heading
                    .cursor_pointer()
                    .hover(move |style| style.text_color(hover))
                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        this.hover_tile(key, *hovered, cx)
                    }))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle(Fold::Trace(index), cx)),
                    )
            });
        // A folded trace builds nothing of its steps (second review of PR #232, finding 16).
        let body = (open > 0.).then(|| {
            let steps = trace.steps.len();
            let rows: Vec<AnyElement> = trace
                .steps
                .iter()
                .enumerate()
                .filter(|(_, step)| !matches!(step, Step::Phase(phase) if phase.hidden))
                .map(|(at, step)| {
                    let last = at + 1 == steps;
                    self.built(1);
                    self.render_step(index, at, step, last, trace.is_active(at), now, window, cx)
                })
                .collect();
            v_flex().w_full().children(rows)
        });
        let width = self.list_width(window);
        v_flex()
            .w_full()
            .child(heading)
            .when_some(body, |view, body| {
                view.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .opacity(open)
                        .child(if open < 1. {
                            Disclosure::new(body, width, open).into_any_element()
                        } else {
                            body.into_any_element()
                        }),
                )
            })
            .into_any_element()
    }

    /// The transcript's width inside its side padding, for what grows to its natural height.
    fn list_width(&self, _window: &Window) -> gpui::Pixels {
        self.list_width
            .get()
            .map(|width| width - px(2. * space::XL))
            .unwrap_or(px(size::INSPECTOR_WIDTH))
    }

    #[allow(clippy::too_many_arguments)]
    fn render_step(
        &self,
        entry: usize,
        index: usize,
        step: &Step,
        last: bool,
        active: bool,
        now: Instant,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (content, branch, appeared): (AnyElement, bool, Instant) = match step {
            Step::Note { text, appeared, .. } => (
                div()
                    .py(px(space::XS))
                    .line_height(relative(1.6))
                    .text_color(ink(Ink::Note, cx))
                    .child(plain(text))
                    .into_any_element(),
                index == 0,
                *appeared,
            ),
            Step::Phase(phase) => (
                self.render_phase(entry, index, phase, active, now, window, cx),
                true,
                phase.appeared,
            ),
        };
        let row = timeline::step(last, branch, content, cx);
        // A step arriving while the agent works grows in and fades up.
        let shown = if studio_motion::enabled(cx) {
            arrival(appeared, now)
        } else {
            1.
        };
        if shown < 1. {
            let width = self.list_width(window);
            div()
                .w_full()
                .overflow_hidden()
                .opacity(shown)
                .child(Disclosure::new(row, width, shown))
                .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_phase(
        &self,
        entry: usize,
        index: usize,
        phase: &Phase,
        active: bool,
        now: Instant,
        window: &mut Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let animate = studio_motion::enabled(cx);
        let calls = phase.calls();
        let (title, tile, icon) = if calls.is_empty() {
            (
                if active { "Thinking…" } else { "Thought" }.to_owned(),
                Tile::Neutral,
                IconName::Dash,
            )
        } else {
            let summary = crate::activity::summary(&calls, active);
            (summary.title, summary.tile, item_icon(&summary.icon))
        };
        let working = active && phase.is_running();
        let open = phase.shown.shown(now, animate);
        let key = TileKey::Phase(entry, index);
        let morph = self.tile_morph(key, phase.shown.is_open() && !active, now, animate);
        let (face, mark) = if working {
            (Tile::Neutral, ds::working_mark().into_any_element())
        } else {
            (tile, tile_mark(icon, tile, cx).into_any_element())
        };
        let started = self
            .conversation(cx)
            .entries
            .get(entry)
            .and_then(|entry| match &entry.kind {
                EntryKind::Trace(trace) => Some(trace.started),
                _ => None,
            })
            .unwrap_or(now);
        let label: AnyElement = if active && animate {
            let elapsed = now.saturating_duration_since(started).as_secs_f32();
            motion::shimmer(title.into(), elapsed, cx)
        } else {
            text::muted(title)
                .single_line()
                .truncate()
                .into_any_element()
        };
        let hover = ink(Ink::Strong, cx);
        let heading = h_flex()
            .id(SharedString::from(format!("agent-phase-{entry}-{index}")))
            .w_full()
            .gap(px(space::MD))
            .py(px(space::XS))
            .line_height(px(LINE))
            .text_color(Color::Muted.color(cx))
            .cursor_pointer()
            .hover(move |style| style.text_color(hover))
            .child(timeline::tile_morph(
                face,
                mark,
                ds::icon::chevron(open, timeline::tile_ink(face, cx)).into_any_element(),
                morph,
                cx,
            ))
            .child(div().min_w_0().flex_1().overflow_hidden().child(label))
            .on_hover(
                cx.listener(move |this, hovered: &bool, _, cx| this.hover_tile(key, *hovered, cx)),
            )
            .on_click(
                cx.listener(move |this, _, _, cx| this.toggle(Fold::Phase(entry, index), cx)),
            );
        // A folded phase builds nothing of its items (second review of PR #232, finding 16).
        let body = (open > 0.).then(|| {
            let count = phase.items.len();
            let items: Vec<AnyElement> = phase
                .items
                .iter()
                .enumerate()
                .map(|(at, item)| {
                    self.built(1);
                    let content = match item {
                        Item::Call(call) => self.render_call(
                            entry,
                            index,
                            at,
                            &call.call,
                            call.open.shown(now, animate),
                            cx,
                        ),
                        Item::Thought(thinking) => {
                            let open = thinking.open.is_open();
                            let first = thinking
                                .text
                                .split_whitespace()
                                .collect::<Vec<_>>()
                                .join(" ");
                            v_flex()
                                .id(SharedString::from(format!(
                                    "agent-thought-{entry}-{index}-{at}"
                                )))
                                .py(px(space::XS))
                                .line_height(px(LINE))
                                .cursor_pointer()
                                .child(
                                    text::muted(if open { "Thinking".to_owned() } else { first })
                                        .single_line()
                                        .truncate(),
                                )
                                .when(open, |thought| {
                                    thought.child(
                                        div()
                                            .pt(px(space::XS))
                                            .text_color(ink(Ink::Faint, cx))
                                            .child(thinking.text.clone()),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle(Fold::Item(entry, index, at), cx)
                                }))
                                .into_any_element()
                        }
                    };
                    timeline::step(at + 1 == count, true, content, cx).into_any_element()
                })
                .collect();
            v_flex().w_full().children(items)
        });
        let width = self.list_width(window) - px(timeline::RAIL_INDENT);
        v_flex()
            .w_full()
            .child(heading)
            .when_some(body, |view, body| {
                view.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .opacity(open)
                        .child(if open < 1. {
                            Disclosure::new(body, width, open).into_any_element()
                        } else {
                            body.into_any_element()
                        }),
                )
            })
            .into_any_element()
    }

    /// A tool call in a phase, drawn from its presentation alone: its icon (the working mark
    /// while it runs), its verb, and what it acts on in a line, and (for a call with output, or
    /// one that failed) a toggle that shows its lines.
    fn render_call(
        &self,
        entry: usize,
        step: usize,
        item: usize,
        call: &ToolCall,
        open: f32,
        cx: &Context<Self>,
    ) -> AnyElement {
        let failed = call.status == ToolStatus::Failed;
        let running = call.status.live();
        let presentation = &call.presentation;
        let action = call.verb();
        let target = presentation
            .detail
            .clone()
            .or_else(|| presentation.title.clone())
            .unwrap_or_default();
        let is_file = matches!(call.kind, ToolKind::Read | ToolKind::Edit | ToolKind::Write);
        let has_detail = !call.output.trim().is_empty() || failed;
        let target_color = if failed { Color::Error } else { Color::Default };
        let code = code_font(cx);
        let target_view: AnyElement = if is_file {
            h_flex()
                .min_w_0()
                .gap(px(space::XS))
                .px(px(space::XS))
                .rounded(px(radii(cx).xs))
                .bg(ink(Ink::Fill, cx))
                .child(ds::icon::meta(IconName::FileGeneric))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(target.rsplit('/').next().unwrap_or(&target).to_owned()),
                )
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(target.clone())
                .into_any_element()
        };
        let summary = h_flex()
            .id(SharedString::from(format!(
                "agent-call-{entry}-{step}-{item}"
            )))
            .w_full()
            .min_w_0()
            .gap(px(space::SM))
            .py(px(space::XS))
            .line_height(px(LINE))
            .child(if running {
                ds::working_mark().into_any_element()
            } else {
                ds::icon::meta(item_icon(&presentation.icon))
                    .color(if failed { Color::Error } else { Color::Muted })
                    .into_any_element()
            })
            .when(!action.is_empty(), |row| {
                row.child(text::muted(action.to_owned()).color(if failed {
                    Color::Error
                } else {
                    Color::Muted
                }))
            })
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .font_family(code.clone())
                    .text_size(text::meta_size(cx))
                    .text_color(target_color.color(cx))
                    .child(target_view),
            )
            .when(failed, |row| {
                row.child(ds::icon::meta(IconName::Close).color(Color::Error))
            })
            .when(has_detail, |row| {
                row.cursor_pointer()
                    .child(ds::icon::chevron(open, Color::Muted.color(cx)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle(Fold::Item(entry, step, item), cx)
                    }))
            });
        v_flex()
            .w_full()
            .min_w_0()
            .child(summary)
            // A folded call reads nothing of its output (second review of PR #232, finding 16).
            .when(open > 0., |view| {
                let lines: Vec<&str> = call.output.lines().collect();
                let skipped = lines.len().saturating_sub(DETAIL_LINES);
                self.built(lines.len() - skipped);
                view.child(
                    v_flex()
                        .min_w_0()
                        .pb(px(space::MD))
                        .pl(px(size::ROW_ICON))
                        .opacity(open)
                        .font_family(code)
                        .text_size(text::meta_size(cx))
                        .line_height(px(LINE))
                        .text_color(if failed {
                            Color::Error.color(cx)
                        } else {
                            Color::Muted.color(cx)
                        })
                        .when(skipped > 0, |lines| {
                            lines.child(text::meta(format!("… {skipped} earlier lines")))
                        })
                        .children(lines[skipped..].iter().map(|line| {
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(line.to_string())
                        })),
                )
            })
            .into_any_element()
    }

    fn render_jump(&self, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .absolute()
            .bottom(px(space::MD))
            .left_0()
            .w_full()
            .justify_center()
            .child(
                ds::icon_button("agent-jump", IconName::ArrowDown)
                    .variant(Variant::Outline)
                    .tip(ds::tooltip("Scroll to the end").clear_of(&self.foot))
                    .on_click(cx.listener(|this, _, _, cx| this.jump_to_end(cx))),
            )
    }

    /// Set as they are laid out: where the composer's foot is drawn, and how tall an
    /// approval's details are.
    fn render_bottom(
        &mut self,
        now: Instant,
        (composer_foot, details): (&Measured, &Measured),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let shelf = self.render_shelf(now, details.clone(), window, cx);
        let composer_foot = composer_foot.clone();
        let composer = self.render_composer(window, cx).into_any_element();
        // A question's card stands on the composer's foot and may rise to the view's top.
        let card_room = self
            .room
            .get()
            .zip(self.below_composer.get())
            .map(|(room, below)| room - below);
        let card = self.render_question(card_room, cx);
        let covered = card.is_some();
        let fade = self.card_progress(covered, now, studio_motion::enabled(cx));
        let composer = div()
            .when(covered, |composer| {
                if fade >= 1. {
                    composer.invisible()
                } else {
                    composer.opacity(1. - fade)
                }
            })
            .when(!covered, |composer| composer.opacity(fade))
            .child(composer);
        let stack = div()
            .relative()
            .w_full()
            .child(composer)
            .child(
                canvas(
                    move |bounds, _, _| composer_foot.set(Some(bounds.bottom())),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(card.map(|card| {
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(px(-space::MD * (1. - fade)))
                    .opacity(fade)
                    .child(card)
            }));
        v_flex()
            .flex_none()
            .w_full()
            .px(px(space::MD))
            .pb(px(space::SM))
            .gap(px(space::SM))
            .children(shelf)
            .child(stack)
            .child(self.render_footer(cx))
    }

    /// The approval in front, as a request card over the composer. Its buttons decide the card
    /// they were drawn on, by its identity, never "whatever is in front" when the click lands
    /// (round 2, finding 2).
    /// `measured`: how tall its details are drawn, set as they are laid out.
    fn render_shelf(
        &mut self,
        now: Instant,
        measured: Measured,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // What the card shows of the approval in front, taken without copying what it would do:
        // that is inspected once per approval and kept (second review of PR #232, finding 16).
        let live = self.live.clone();
        let (approval, shown) = {
            let Some((approval, _)) = live.read(cx).conversation.approvals.front() else {
                // No card: this view's keys decide nothing.
                self.ledge = None;
                return None;
            };
            // Kept, or made now for a card that is new.
            let shown = match &self.inspection {
                Some((id, kept)) if *id == approval.id => Ok(kept.clone()),
                _ => Err(inspect(&approval.operation)),
            };
            let front = Front {
                id: approval.id.clone(),
                title: approval.title.clone(),
                reason: approval.reason.clone(),
            };
            (front, shown)
        };
        let Inspected {
            inspection,
            document,
        } = match shown {
            Ok(kept) => kept,
            Err(fresh) => self.keep_inspection(&approval.id, fresh, cx),
        };
        let verbs = inspection.verbs;
        let id = approval.id.clone();
        let decide = |decision: Decision| {
            let id = id.clone();
            cx.listener(move |this, _, _, cx| this.decide(&id, decision, cx))
        };
        let actions = h_flex()
            .flex_none()
            .gap(px(space::XS))
            .child(
                div().debug_selector(|| "agent-deny".into()).child(
                    ds::button("agent-deny", verbs.deny)
                        .variant(Variant::Ghost)
                        .tip(ds::tooltip_for_action(verbs.deny, &Deny).clear_of(&self.foot))
                        .on_click(decide(Decision::Deny)),
                ),
            )
            .child(
                div().debug_selector(|| "agent-allow".into()).child(
                    ds::button("agent-allow", verbs.allow)
                        .variant(Variant::Primary)
                        .tip(ds::tooltip_for_action(verbs.allow, &Allow).clear_of(&self.foot))
                        .on_click(decide(Decision::Allow)),
                ),
            );
        let code = code_font(cx);
        // Everything it authorizes, whole (finding 3, rounds 1 and 2), behind its Details:
        // why it asks, where it acts, then every line of what it runs or changes. Lines wrap
        // rather than end in an ellipsis; a long change folds after its first lines and says
        // how many more there are, and the whole scrolls within the card.
        let open = self.approval_open.as_ref() == Some(&approval.id);
        let lines = &inspection.lines;
        let detail = (!lines.is_empty()).then(|| {
            let shown = if open {
                lines.len()
            } else {
                lines.len().min(SHELF_LINES)
            };
            let hidden = lines.len() - shown;
            let id = approval.id.clone();
            v_flex()
                .debug_selector(|| "agent-approval-lines".into())
                .pt(px(space::XS))
                .font_family(code.clone())
                .text_size(text::meta_size(cx))
                .children(lines.iter().take(shown).map(|line| {
                    let color = if line.starts_with("@@") {
                        Color::Muted
                    } else if line.starts_with('+') {
                        Color::Created
                    } else if line.starts_with('-') {
                        Color::Deleted
                    } else {
                        Color::Default
                    };
                    div()
                        .min_w_0()
                        .text_color(color.color(cx))
                        .child(line.clone())
                }))
                .when(hidden > 0, |lines| {
                    lines.child(
                        ds::button("agent-approval-all", format!("Show {hidden} more lines"))
                            .variant(Variant::Ghost)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.approval_open = Some(id.clone());
                                // The card is in the part under the transcript, which is cached.
                                this.under.update(cx, |_, cx| cx.notify());
                            })),
                    )
                })
        });
        // Its title line and its controls keep their height; its open details take what the
        // view's height leaves beside everything else under the transcript, between three lines
        // and a bound, and scroll (fourth review of #235, finding 5).
        let details_height = match (self.room.get(), self.beside_details.get()) {
            (Some(room), Some(beside)) => (room - beside).clamp(px(LINE * 3.), px(SHELF_HEIGHT)),
            _ => px(SHELF_HEIGHT),
        };
        let details_open = self.details_open.as_ref() == Some(&approval.id);
        let toggle = {
            let (id, view) = (approval.id.clone(), cx.entity().downgrade());
            move |_: &mut Window, cx: &mut App| {
                view.update(cx, |this, cx| this.toggle_details(&id, cx))
                    .ok();
            }
        };
        let card = ds::request_card(
            "agent-approval-card",
            IconName::Lock,
            Color::Warning,
            approval.title.clone(),
        )
        .details_open(details_open, toggle)
        .tips_clear_of(&self.foot)
        .details_tip(ds::tooltip_for_action(
            if details_open {
                "Hide details"
            } else {
                "Show details"
            },
            &ToggleApprovalDetails,
        ))
        .details_max_h(details_height)
        .on_details_bounds(move |bounds| measured.set(Some(bounds.size.height)))
        .actions(actions);
        let card = approval
            .reason
            .clone()
            .into_iter()
            .fold(card, |card, reason| card.detail_text(reason));
        let card = inspection.rows.iter().fold(card, |card, (label, value)| {
            card.detail_row(*label, value.clone())
        });
        let card = match detail {
            Some(detail) => card.detail(detail),
            None => card,
        };
        // A document it would carry out (a plan), whole, as a reply is drawn.
        let card = match document {
            Some(document) => card.detail(
                div()
                    .debug_selector(|| "agent-approval-document".into())
                    .pt(px(space::XS))
                    .child(MarkdownElement::new(document, reply_style(window, cx))),
            ),
            None => card,
        };
        let shown = self.shelf_progress(&approval.id, now, studio_motion::enabled(cx));
        Some(
            div()
                // Every control of the card is named by this interaction's instance, so a press
                // begun on one card is never completed on the card that replaces it: GPUI keeps a
                // pending press by element id (third review of PR #232, finding 2).
                .id(interaction_element("agent-approval", &approval.id))
                .relative()
                .top(px(space::MD * (1. - shown)))
                .opacity(shown)
                .child(card)
                .into_any_element(),
        )
    }

    /// Keeps what the new card in front, `id`, shows, made once for it rather than on every
    /// frame: its inspection, and its document ready to draw.
    fn keep_inspection(
        &mut self,
        id: &agent_provider::InteractionId,
        inspection: Inspection,
        cx: &mut Context<Self>,
    ) -> Inspected {
        let document = inspection
            .document
            .clone()
            .map(|document| cx.new(|cx| Markdown::new(document.into(), None, None, cx)));
        let inspected = Inspected {
            inspection: Rc::new(inspection),
            document,
        };
        // A card whose details arrive open (a plan) is drawn with them open until closed.
        if inspected.inspection.arrives_open {
            self.details_open = Some(id.clone());
        }
        self.inspection = Some((id.clone(), inspected.clone()));
        inspected
    }

    fn render_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.composer.focus_handle(cx).contains_focused(window, cx);
        let live = self.live.read(cx);
        let running = live.conversation.is_running();
        // A running agent shows what its program was started with; none running, what the next
        // will be (second review of PR #232, finding 1).
        let (provider, chosen, access) = (
            live.launched()
                .map_or(live.provider, |launched| launched.provider),
            live.shown_model(),
            live.shown_access(),
        );
        let spoken = live.conversation.model.clone();
        let has_value = !self.composer.read(cx).text(cx).trim().is_empty();
        let info = provider.info();
        // What its program said it offers, else its row's list.
        let shown = crate::models::shown(live, provider, cx);
        let chosen = chosen.map(str::to_owned);
        let effort = live.shown_effort().map(str::to_owned);
        let model_label = match &chosen {
            Some(id) => shown
                .offered
                .model(Some(id))
                .map_or_else(|| id.clone(), |model| model.label.clone()),
            None => {
                model_name(spoken.as_deref()).unwrap_or_else(|| crate::models::DEFAULT.to_owned())
            }
        };
        // The efforts the model offers, as its program said; a chosen one the program did not
        // list stays shown beside the default, so it can be taken back.
        let mut efforts = shown.efforts(chosen.as_deref());
        if efforts.is_empty()
            && let Some(effort) = &effort
        {
            efforts = [None, Some(effort.clone())]
                .into_iter()
                .map(|id| crate::models::Choice {
                    label: id.as_deref().map_or_else(
                        || crate::models::DEFAULT.to_owned(),
                        crate::models::capitalized,
                    ),
                    id,
                    about: None,
                })
                .collect();
        }
        let offers_effort = !efforts.is_empty();
        // A tab keeps its conversation's agent once anything was said in it.
        let other_agents = self.can_change_agent(cx);

        let entity = cx.entity().downgrade();
        let session = self.live.clone();
        let current = (provider, chosen.clone());
        // Not while a turn runs: its program would go with what it was doing (finding 8).
        let may_switch = live.may_switch();
        let model_select = PopoverMenu::new("agent-model-menu")
            .with_handle(self.model_menu.clone())
            .anchor(gpui::Anchor::BottomLeft)
            .trigger(
                ds::value_select("agent-model", model_label)
                    .start_icon(Icon::new(provider_icon(provider)))
                    .disabled(!may_switch)
                    // A tooltip over its own open menu would hide it (found by the signed-in
                    // acceptance run, where the access menu's covered its choices).
                    .when(!self.model_menu.is_deployed(), |select| {
                        select.tip(
                            ds::tooltip(if may_switch {
                                "Agent and model"
                            } else {
                                "Stop the agent, or let it finish, to change this"
                            })
                            .clear_of(&self.foot),
                        )
                    }),
            )
            .menu(move |window, cx| {
                let entity = entity.clone();
                let session = session.clone();
                let current = current.clone();
                // Which agents are here, looked for again when the last look is old, and which
                // models each offers, asked once for where it would run.
                crate::found::look(false, cx);
                crate::models::want(&session, cx);
                let observed = session.clone();
                // Built again while open, as a look or an answer lands: each notifies the
                // session. It still closes on a pick.
                let menu =
                    ds::menu::ContextMenu::build_persistent(window, cx, move |menu, _, cx| {
                        let mut menu = menu.keep_open_on_confirm(false);
                        for info in PROVIDERS
                            .iter()
                            .filter(|info| other_agents || info.id == current.0)
                        {
                            menu = menu.header(info.label);
                            let (status, usable) = agent_status(info, cx);
                            if let Some(status) = status {
                                menu = menu.item(status);
                            }
                            if !usable {
                                continue;
                            }
                            let shown = crate::models::shown(session.read(cx), info.id, cx);
                            if let Some((note, why)) = shown.note(info.label) {
                                let note = ds::menu::ContextMenuEntry::new(note)
                                    .icon(match shown.source {
                                        crate::models::Source::Asking => IconName::Clock,
                                        _ => IconName::Info,
                                    })
                                    .disabled(true);
                                menu = menu.item(match why {
                                    Some(why) => note.aside(why),
                                    None => note,
                                });
                            }
                            let provider = info.id;
                            for choice in shown.models() {
                                let entity = entity.clone();
                                let toggled = current == (provider, choice.id.clone());
                                let id = choice.id;
                                menu = menu.item(choice_row(
                                    choice.label,
                                    choice.about,
                                    toggled,
                                    move |window, cx| {
                                        let id = id.clone();
                                        entity
                                            .update(cx, |this, cx| {
                                                this.choose_model(provider, id, window, cx)
                                            })
                                            .ok();
                                    },
                                ));
                            }
                        }
                        if crate::found::can_look(cx) {
                            menu = menu.separator().item(
                                ds::menu::ContextMenuEntry::new("Look for agents again")
                                    .icon(IconName::RotateCw)
                                    .handler(|_, cx| crate::found::look(true, cx)),
                            );
                        }
                        menu
                    });
                menu.update(cx, |_, cx| {
                    cx.observe_in(&observed, window, |menu, _, window, cx| {
                        menu.rebuild(window, cx)
                    })
                    .detach()
                });
                Some(menu)
            });
        let entity = cx.entity().downgrade();
        // The effort alone, after the icon for reasoning: the pill stays short beside the
        // model's and the access's.
        let effort_label = effort.as_deref().map_or_else(
            || crate::models::DEFAULT.to_owned(),
            crate::models::capitalized,
        );
        let effort_select = offers_effort.then(|| {
            let chosen_effort = effort.clone();
            PopoverMenu::new("agent-effort-menu")
                .with_handle(self.effort_menu.clone())
                .anchor(gpui::Anchor::BottomLeft)
                .trigger(
                    ds::value_select("agent-effort", effort_label)
                        .start_icon(Icon::new(IconName::ToolThink))
                        .disabled(!may_switch)
                        .when(!self.effort_menu.is_deployed(), |select| {
                            select.tip(
                                ds::tooltip(if may_switch {
                                    "How much the model reasons"
                                } else {
                                    "Stop the agent, or let it finish, to change this"
                                })
                                .clear_of(&self.foot),
                            )
                        }),
                )
                .menu(move |window, cx| {
                    let entity = entity.clone();
                    let efforts = efforts.clone();
                    let chosen_effort = chosen_effort.clone();
                    Some(ds::menu::ContextMenu::build(
                        window,
                        cx,
                        move |mut menu, _, _| {
                            menu = menu.header("Effort");
                            for choice in efforts.iter().cloned() {
                                let entity = entity.clone();
                                let toggled = chosen_effort == choice.id;
                                let id = choice.id;
                                menu = menu.item(choice_row(
                                    choice.label,
                                    choice.about,
                                    toggled,
                                    move |_, cx| {
                                        let id = id.clone();
                                        entity.update(cx, |this, cx| this.set_effort(id, cx)).ok();
                                    },
                                ));
                            }
                            menu
                        },
                    ))
                })
        });
        let entity = cx.entity().downgrade();
        // What the program is told at launch, and so what is left to the person (finding 2):
        // its row's summary, one sentence, in the tooltip and beside each choice; the rest of
        // it is behind the empty conversation's Details (spec 056, text pass of 2026-12-18).
        let summary = info.policy(access).summary;
        let access_select = PopoverMenu::new("agent-access-menu")
            .with_handle(self.permission_menu.clone())
            .anchor(gpui::Anchor::BottomLeft)
            .trigger(
                ds::value_select("agent-access", access.label())
                    .start_icon(Icon::new(match access {
                        Access::Ask => IconName::Lock,
                        Access::Full => IconName::LockOff,
                    }))
                    .disabled(!may_switch)
                    .when(!self.permission_menu.is_deployed(), |select| {
                        select.tip(ds::tooltip(summary).clear_of(&self.foot))
                    }),
            )
            .menu(move |window, cx| {
                let entity = entity.clone();
                Some(ds::menu::ContextMenu::build(
                    window,
                    cx,
                    move |mut menu, _, _| {
                        menu = menu.header("Access");
                        for choice in Access::ALL {
                            let entity = entity.clone();
                            menu = menu.item(choice_row(
                                choice.label().to_owned(),
                                Some(info.policy(choice).summary.to_owned()),
                                access == choice,
                                move |_, cx| {
                                    entity
                                        .update(cx, |this, cx| this.set_access(choice, cx))
                                        .ok();
                                },
                            ));
                        }
                        menu
                    },
                ))
            });
        let send = self.render_send(running, has_value, window, cx);
        let measured = self.composer_width.clone();
        ds::floating_card(focused, cx)
            .debug_selector(|| "agent-composer".into())
            .relative()
            .child(
                canvas(
                    move |bounds, _, _| measured.set(Some(bounds.size.width)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .key_context("AgentComposer")
                    .px(px(space::LG))
                    .pt(px(space::MD))
                    .pb(px(space::SM))
                    .text_size(text::body_size(cx))
                    .child(self.composer.clone()),
            )
            .child(
                h_flex()
                    .gap(px(space::XS))
                    .px(px(space::SM))
                    .pb(px(space::SM))
                    .child(ds::icon_button("agent-add", IconName::Plus).tip(
                        ds::tooltip("Attaching files is not available yet").clear_of(&self.foot),
                    ))
                    .child(
                        // The pills are lifted: a strip, so a narrow composer cuts what does
                        // not fit without cutting their outlines (spec 002).
                        ds::control_strip()
                            .debug_selector(|| "agent-composer-controls".into())
                            .flex_1()
                            .gap(px(space::XS))
                            .child(
                                div()
                                    .debug_selector(|| "agent-model-select".into())
                                    .child(model_select),
                            )
                            .when_some(effort_select, |strip, effort_select| {
                                strip.child(
                                    div()
                                        .debug_selector(|| "agent-effort-select".into())
                                        .child(effort_select),
                                )
                            })
                            .child(
                                div()
                                    .debug_selector(|| "agent-access-select".into())
                                    .child(access_select),
                            ),
                    )
                    .child(send),
            )
    }

    /// The send button: a square that grows into a pill naming what it does when there is
    /// something to send, and whose line rolls up to Stop while the agent works.
    fn render_send(
        &mut self,
        running: bool,
        has_value: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = running && !has_value;
        let enabled = busy || has_value;
        let face = Face {
            label: if busy { "Stop" } else { "Send" },
            stop: busy,
            expanded: !busy && has_value,
        };
        let square = size::BAR_BUTTON;
        let label_width = {
            let font = window.text_style().font();
            let size = text::meta_size(cx).to_pixels(window.rem_size());
            let line = window.text_system().shape_line(
                face.label.into(),
                size,
                &[TextRun {
                    len: face.label.len(),
                    font,
                    color: ink(Ink::Strong, cx),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }],
                None,
            );
            f32::from(line.width)
        };
        let target = square + label_width + space::MD;
        let now = studio_motion::now(cx);
        let frame = self
            .send_morph
            .frame(face, square, target, studio_motion::enabled(cx), now);
        let (fill, on) = if enabled {
            (ink(Ink::Strong, cx), surface::document(cx))
        } else {
            (ink(Ink::Edge, cx), Color::Muted.color(cx))
        };
        let corner = radii(cx).sm;
        let line = |face: Face, open: f32| {
            h_flex()
                .h(px(square))
                .pl(px((square - size::DISCLOSURE) / 2.))
                .gap(px(space::SM))
                .child(
                    div()
                        .size(px(size::DISCLOSURE))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if face.stop {
                            div()
                                .size(px(space::MD))
                                .rounded(px(corner / 4.))
                                .bg(on)
                                .into_any_element()
                        } else {
                            ds::icon::meta(IconName::ArrowUp)
                                .color(Color::Custom(on))
                                .into_any_element()
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_size(text::meta_size(cx))
                        .font_weight(text::weight::HEADING)
                        .text_color(on)
                        .opacity(open)
                        .child(face.label),
                )
        };
        let lines: Vec<AnyElement> = match frame.roll {
            Some((old, dir, p)) => vec![
                line(old, frame.open)
                    .absolute()
                    .left_0()
                    .top(px(-dir * p * square))
                    .opacity(1. - p)
                    .into_any_element(),
                line(face, frame.open)
                    .absolute()
                    .left_0()
                    .top(px(dir * (1. - p) * square))
                    .opacity(p.max(0.2))
                    .into_any_element(),
            ],
            None => vec![
                line(face, frame.open)
                    .absolute()
                    .left_0()
                    .top_0()
                    .into_any_element(),
            ],
        };
        let hover = surface::control_hover(fill, cx);
        // This view's own send or stop: a tab's button acts on the tab's session wherever the
        // keyboard is.
        let press = cx.listener(move |this, _, window, cx| {
            if busy {
                this.stop(&Stop, window, cx)
            } else {
                this.send(&Send, window, cx)
            }
        });
        div()
            .id("agent-send")
            .flex_none()
            .relative()
            .w(px(frame.width))
            .h(px(square))
            .rounded(px(corner))
            .bg(fill)
            .overflow_hidden()
            .when(enabled, |button| {
                button
                    .shadow(ds::elevation::control(cx))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(press)
            })
            .children(lines)
            .tip(
                if busy {
                    ds::tooltip_for_action("Stop", &Stop)
                } else {
                    ds::tooltip_for_action("Send", &Send)
                }
                .clear_of(&self.foot),
            )
            .into_any_element()
    }

    /// The line under the composer: where the agent works, and how full its context is.
    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let usage = self.conversation(cx).usage;
        let ratio = usage.map(|usage| usage.fraction());
        let color = match ratio {
            Some(ratio) if ratio >= 0.9 => Color::Error,
            Some(ratio) if ratio >= 0.75 => Color::Warning,
            _ => Color::Muted,
        };
        let headline = ratio
            .map(|ratio| format!("{:.0}% context used", ratio * 100.))
            .unwrap_or_else(|| "No context used yet".into());
        let detail = usage.map(|usage| {
            format!(
                "{} / {} tokens",
                tokens_label(usage.used),
                tokens_label(usage.window)
            )
        });
        h_flex()
            .min_w_0()
            .px(px(space::LG))
            .gap(px(space::LG))
            .child({
                let chip = crate::launch::folder_chip(self.live.read(cx), cx);
                div()
                    .id("agent-folder")
                    .debug_selector(|| "agent-folder".into())
                    .child(ds::meta(
                        match chip.kind {
                            ChipKind::Folder => IconName::Folder,
                            ChipKind::Refused => IconName::Warning,
                            ChipKind::Demo => IconName::PlayFilled,
                        },
                        chip.label,
                    ))
                    // The folder under the composer is where the session's agent works: clicking
                    // it picks another, with the system's own folder picker, as its key does
                    // (constitution VIII): one action, which the tooltip names, with the folder
                    // or what is wrong with it on the line under.
                    .when(chip.picks, |element| {
                        element
                            .tip(
                                ds::tooltip_for_action(
                                    "Pick the working folder",
                                    &PickWorkingFolder,
                                )
                                .meta(chip.about.clone())
                                .clear_of(&self.foot),
                            )
                            .cursor_pointer()
                            .on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(PickWorkingFolder), cx)
                            })
                    })
                    .when(!chip.picks, |element| {
                        element.tip(
                            match chip.kind {
                                ChipKind::Folder => {
                                    ds::tooltip("Working folder").meta(chip.about.clone())
                                }
                                ChipKind::Refused | ChipKind::Demo => ds::tooltip(chip.about),
                            }
                            .clear_of(&self.foot),
                        )
                    })
            })
            // Recording keeps every line a session's program and Studio exchange, so the panel
            // says so wherever the conversation is shown: from the session's own recorder, as it
            // stands (round 2 of PR #232's review, finding 11).
            .when_some(self.live.read(cx).recording(), |row, recording| {
                let (icon, label, tip) = match recording {
                    agent_provider::RecordingState::Writing(file) => (
                        IconName::Eye,
                        "Recording",
                        format!("Every line goes to {}", file.display()),
                    ),
                    agent_provider::RecordingState::Failed(why) => {
                        (IconName::Warning, "Not recording", why)
                    }
                    agent_provider::RecordingState::Starting => (
                        IconName::Eye,
                        "Recording",
                        "Starting the recording of every line".to_owned(),
                    ),
                };
                row.child(
                    div()
                        .id("agent-recording")
                        .child(ds::meta(icon, label))
                        .tip(ds::tooltip(tip).clear_of(&self.foot)),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("agent-context")
                    .child(ds::gauge_ring(ratio.unwrap_or(0.), color.color(cx)))
                    .tip(
                        ds::tooltip(match detail {
                            Some(detail) => format!("{headline} · {detail}"),
                            None => headline,
                        })
                        .clear_of(&self.foot),
                    ),
            )
    }

    /// The question the agent asks, as a card laid over the composer: an option answers it,
    /// or, where it takes several, each option is picked or unpicked, and Answer sends all that
    /// are picked. `room`: how tall the card may be, from the composer's foot to the view's top,
    /// once measured; its question and options scroll between its title line and its footer
    /// (fourth review of #235, finding 5).
    fn render_question(&self, room: Option<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (question, _) = self.conversation(cx).question.clone()?;
        let several = question.shape.several;
        let picked = self.picked(&question.id).to_vec();
        let corner = radii(cx).sm;
        let options = question.options.iter().enumerate().map(|(index, option)| {
            let hover = surface::hover(cx);
            h_flex()
                .id(("agent-option", index))
                .debug_selector(move || format!("agent-option-{index}"))
                .items_start()
                .gap(px(space::MD))
                .px(px(space::MD))
                .py(px(space::SM))
                .rounded(px(corner))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .when(several, |row| {
                    row.child(ds::check_box(
                        ("agent-option-check", index),
                        ui::ToggleState::from(picked.contains(&index)),
                        cx,
                    ))
                })
                .child(ds::tag(format!("{}", index + 1), cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(space::XXS))
                        .child(text::body(option.label.clone()))
                        .children(option.detail.clone().map(text::meta)),
                )
                .on_click({
                    // The card it was drawn on, by its identity (round 2, finding 2).
                    let id = question.id.clone();
                    cx.listener(move |this, _, window, cx| this.choose(&id, index, window, cx))
                })
        });
        let count = question.options.len().min(9);
        // Nothing to say of a question of one option: the option says it.
        let hint = match (several, picked.len()) {
            (true, 0) => Some("Pick all that apply".to_owned()),
            (true, n) => Some(format!("{n} picked")),
            (false, _) if count > 1 => Some(format!("Press 1–{count} to choose")),
            (false, _) => None,
        };
        let answer = several.then(|| {
            div().debug_selector(|| "agent-answer".into()).child(
                ds::button("agent-answer", "Answer")
                    .variant(Variant::Primary)
                    .disabled(picked.is_empty())
                    .tip(ds::tooltip_for_action("Answer", &AnswerQuestion).clear_of(&self.foot))
                    .on_click({
                        // The card it was drawn on (round 2, finding 2).
                        let id = question.id.clone();
                        cx.listener(move |this, _, window, cx| this.answer_picked(&id, window, cx))
                    }),
            )
        });
        Some(
            ds::card(cx)
                // Every control of the card (its options and Skip) is named by this question's
                // instance (third review of PR #232, finding 2).
                .id(interaction_element("agent-question", &question.id))
                .debug_selector(|| "agent-question-card".into())
                .when_some(room, |card, room| card.max_h(room))
                .key_context("QuestionCard")
                .track_focus(&self.question_focus)
                .shadow(ds::elevation::float(cx))
                .occlude()
                .child(
                    ds::card_header(cx)
                        .child(ds::icon::lead(IconName::Chat).color(Color::Accent))
                        .child(div().flex_1().min_w_0().child(text::meta(
                            question.header.clone().unwrap_or_else(|| "Question".into()),
                        )))
                        // One of several the agent asked at once, each answered in turn.
                        .children(
                            question
                                .place
                                .map(|(at, of)| text::meta(format!("{at} of {of}"))),
                        ),
                )
                .child(
                    v_flex()
                        .id("agent-question-body")
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(
                            v_flex()
                                .px(px(space::LG))
                                .pt(px(space::MD))
                                .pb(px(space::XS))
                                .child(
                                    text::body(question.prompt.clone())
                                        .weight(text::weight::HEADING),
                                ),
                        )
                        .child(v_flex().p(px(space::XS)).children(options)),
                )
                .child(
                    ds::card_footer(cx)
                        .child(div().flex_1().children(hint.map(text::meta)))
                        .child(
                            div().debug_selector(|| "agent-skip".into()).child(
                                ds::button("agent-skip", "Skip")
                                    .variant(Variant::Outline)
                                    .tip(
                                        ds::tooltip_for_action("Skip", &SkipQuestion)
                                            .clear_of(&self.foot),
                                    )
                                    .on_click({
                                        // The card it was drawn on (round 2, finding 2).
                                        let id = question.id.clone();
                                        cx.listener(move |this, _, window, cx| {
                                            this.answer(&id, Answer::Skip, window, cx)
                                        })
                                    }),
                            ),
                        )
                        .children(answer),
                )
                .into_any_element(),
        )
    }
}

/// The element id of interaction `id`'s card, which every control inside it is named under:
/// unique for each interaction presented.
fn interaction_element(kind: &str, id: &agent_provider::InteractionId) -> gpui::ElementId {
    gpui::ElementId::Name(format!("{kind}-{}", id.instance).into())
}

/// Tokens as a person reads them: "39k", "1.2M".
fn tokens_label(tokens: u64) -> String {
    match tokens {
        0..=999 => tokens.to_string(),
        1_000..=999_999 => format!("{}k", (tokens as f64 / 1000.).round()),
        _ => format!("{:.1}M", tokens as f64 / 1_000_000.),
    }
}

/// A row of the model or the effort menu: its name, ticked when chosen, and what is said of it
/// under the pointer.
fn choice_row(
    label: String,
    about: Option<String>,
    toggled: bool,
    handler: impl Fn(&mut Window, &mut App) + 'static,
) -> ds::menu::ContextMenuEntry {
    let row = ds::menu::ContextMenuEntry::new(label)
        .toggleable(ui::IconPosition::Start, toggled)
        .handler(handler);
    match about {
        Some(about) => row.aside(about),
        None => row,
    }
}

/// An agent's row in the agent menu, as the last look found its program, and whether its models
/// may be picked: found (its version, and its path under the pointer), too old (with the oldest
/// release Studio works with), not signed in (with the command that signs it in), or not
/// installed (with where to get it, which the row opens). No row before a look has finished, or
/// while local agents are off; its models may be picked then, and the launch says what is wrong.
fn agent_status(
    info: &'static agent_provider::ProviderInfo,
    cx: &App,
) -> (Option<ds::menu::ContextMenuEntry>, bool) {
    use agent_provider::Found;
    use ds::menu::ContextMenuEntry;
    let Some(found) = crate::found::of(info.id, cx) else {
        let looking = crate::found::looking(cx);
        let row = looking.then(|| {
            ContextMenuEntry::new("Looking for it")
                .icon(IconName::Clock)
                .disabled(true)
        });
        return (row, true);
    };
    let detect = &info.detect;
    let row = match found {
        Found::Ready { path, version } => ContextMenuEntry::new(match version {
            Some(version) => format!("Found, version {version}"),
            None => "Found".to_owned(),
        })
        .icon(IconName::Check)
        .disabled(true)
        .aside(format!("{}", path.display())),
        Found::TooOld { path, version } => {
            ContextMenuEntry::new(format!("Too old ({version}): update to {}", detect.minimum))
                .icon(IconName::Warning)
                .disabled(true)
                .aside(format!("{}", path.display()))
        }
        Found::SignedOut { path, .. } => {
            ContextMenuEntry::new(format!("Not signed in: run {}", detect.sign_in))
                .icon(IconName::Warning)
                .disabled(true)
                .aside(format!("{}", path.display()))
        }
        Found::Unanswered { path } => ContextMenuEntry::new("No answer: look again")
            .icon(IconName::Warning)
            .disabled(true)
            .aside(format!("{}", path.display())),
        Found::Missing => {
            let install = detect.install;
            ContextMenuEntry::new(format!("Not installed: get {}", info.label))
                .icon(IconName::ArrowUpRight)
                .aside(install)
                .handler(move |_, cx| cx.open_url(install))
        }
    };
    (Some(row), found.usable())
}

/// What the empty panel says when Studio found none of the agents it runs on this computer:
/// each provider row's, by name.
fn none_found() -> String {
    let agents: Vec<&str> = PROVIDERS.iter().map(|info| info.label).collect();
    format!(
        "Install {}, then look again. The demo needs neither.",
        agents.join(" or ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every icon an agent's items name is one Studio's design system draws.
    #[test]
    fn every_items_icon_is_in_the_design_system() {
        for name in agent_provider::glyph::ALL {
            assert!(ds::icon::named(name).is_some(), "{name} names no icon");
        }
    }

    /// A model name the agent or a kept session gives is shown, whatever it is: an empty family
    /// or one that begins with a letter of more than one byte names nothing new, and never panics
    /// (review of PR #232, finding 18).
    #[test]
    fn any_model_name_is_shown_without_panicking() {
        assert_eq!(model_name(Some("claude-")).as_deref(), Some("claude-"));
        assert_eq!(model_name(Some("claude-β-1")).as_deref(), Some("Β 1"));
        assert_eq!(model_name(Some("claude-éclair")).as_deref(), Some("Éclair"));
        assert_eq!(model_name(Some("claude")).as_deref(), Some("claude"));
        assert_eq!(model_name(Some("  ")), None);
    }

    #[test]
    fn a_work_line_names_the_model_and_the_time() {
        assert_eq!(
            work_title(model_name(Some("claude-opus-5-5")).as_deref(), 7, true),
            "Opus 5.5 working for 7s"
        );
        assert_eq!(
            work_title(Some("Opus 5.5"), 125, false),
            "Opus 5.5 worked for 2m 5s"
        );
        assert_eq!(work_title(None, 120, false), "Worked for 2m");
        assert_eq!(
            model_name(Some("gpt-5.5-codex")).as_deref(),
            Some("GPT-5.5 Codex")
        );
    }
}
