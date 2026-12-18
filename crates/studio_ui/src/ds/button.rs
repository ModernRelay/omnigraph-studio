//! Studio's buttons, after Tower's (spec 002, "Buttons"): every text button is a pill and every
//! icon button a circle, in one of six variants — primary (solid ink), secondary (a faint ink
//! fill), outline (a solid item with a hairline and a contact shadow), ghost (nothing until
//! hovered), destructive (solid red) and glass (a floating pill). Zed's `ButtonLike` keeps its
//! corners at 4 px and its colours to itself, so Studio draws its own; it keeps Zed's builder
//! traits, so `.style(ButtonStyle::…)` picks the variant (`Variant::from`) and a button is a
//! `PopoverMenu` trigger as Zed's is.
//!
//! Every button is Zed's 22 px size (`size::BAR_BUTTON`), its label 8 px in and small, a pill
//! or not, so a pill and a rounded button side by side match; a row's is smaller.
//!
//! A disabled button fades to 64 %; a toggled one sits on the pressed fill. Clicks stop at the
//! button and a press leaves the focus where it was, as Zed's buttons do.

use gpui::{
    AnyView, App, BoxShadow, ClickEvent, CursorStyle, DefiniteLength, ElementId, FocusHandle, Hsla,
    MouseButton, Role, Stateful, Window,
};
use ui::prelude::*;
use ui::{ElevationIndex, KeyBinding, TintColor};

use crate::ds;

/// What a button looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// The one action a surface is for: solid ink, white type.
    Primary,
    /// A quiet filled control: a faint ink fill.
    Secondary,
    /// A solid item: the surface's own fill, a hairline and a contact shadow. Cancel, and most
    /// controls on glass.
    Outline,
    /// Nothing until hovered: toolbars, rows, inline actions.
    Ghost,
    /// An action that destroys: solid red, white type.
    Destructive,
    /// A control floating over content (a canvas's bar): a small glass pill.
    Glass,
}

impl From<ButtonStyle> for Variant {
    fn from(style: ButtonStyle) -> Self {
        match style {
            // Studio marks a surface's main action Filled (Insert, Run, Merge, Save).
            ButtonStyle::Filled => Variant::Primary,
            ButtonStyle::Outlined | ButtonStyle::OutlinedGhost | ButtonStyle::OutlinedCustom(_) => {
                Variant::Outline
            }
            ButtonStyle::Tinted(TintColor::Error) => Variant::Destructive,
            ButtonStyle::Tinted(_) => Variant::Primary,
            ButtonStyle::Subtle | ButtonStyle::Transparent => Variant::Ghost,
        }
    }
}

/// A button's height for each of Zed's sizes: the medium one is a control's.
pub fn height(size: ButtonSize) -> Option<f32> {
    match size {
        ButtonSize::Large => Some(ds::size::LARGE_BUTTON),
        ButtonSize::Medium => Some(ds::size::CONTROL),
        ButtonSize::Default => Some(ds::size::BAR_BUTTON),
        ButtonSize::Compact => Some(ds::size::ROW_BUTTON),
        ButtonSize::None => None,
    }
}

/// A text button's padding either side of its content.
fn inset(size: ButtonSize) -> f32 {
    match size {
        ButtonSize::Large => ds::space::LG,
        ButtonSize::Medium => ds::space::CONTROL_INSET,
        ButtonSize::Default => ds::space::MD,
        ButtonSize::Compact => ds::space::SM,
        ButtonSize::None => 0.,
    }
}

/// The paint of one variant, in one state.
struct Paint {
    fill: Hsla,
    hover: Hsla,
    active: Hsla,
    border: Hsla,
    shadows: Vec<BoxShadow>,
    /// The type and icons' colour.
    ink: Color,
}

fn paint(variant: Variant, selected: bool, cx: &App) -> Paint {
    let colors = cx.theme().colors();
    let ink = colors.text;
    let clear = gpui::transparent_black();
    let pressed = ink.opacity(0.07);
    match variant {
        Variant::Primary => Paint {
            fill: ink,
            hover: ink.opacity(0.9),
            active: ink.opacity(0.84),
            // Its ring in its own fill, as interfaces.dev's primary.
            border: ink,
            shadows: ds::elevation::filled(ink),
            ink: Color::Custom(colors.editor_background),
        },
        Variant::Destructive => {
            let red = cx.theme().status().error;
            Paint {
                fill: red,
                hover: red.opacity(0.9),
                active: red.opacity(0.84),
                // As the primary, in red: its text the editor's background, as the primary's,
                // so it reads on a dark theme's lighter red too.
                border: red,
                shadows: ds::elevation::filled(red),
                ink: Color::Custom(colors.editor_background),
            }
        }
        // interfaces.dev's secondary button: its hairline and two soft drops
        // (`shadow-custom`), and a fill a shade off white under the pointer.
        Variant::Outline => Paint {
            fill: if selected {
                colors.editor_background.blend(pressed)
            } else {
                colors.editor_background
            },
            hover: ds::surface::control_hover(colors.editor_background, cx),
            active: colors.editor_background.blend(pressed),
            border: clear,
            shadows: ds::elevation::control(cx),
            ink: Color::Default,
        },
        Variant::Secondary => Paint {
            fill: if selected {
                pressed
            } else {
                ds::surface::highlight(cx)
            },
            hover: ink.opacity(0.065),
            active: ink.opacity(0.08),
            border: clear,
            shadows: Vec::new(),
            ink: Color::Default,
        },
        Variant::Ghost => Paint {
            fill: if selected { pressed } else { clear },
            hover: ds::surface::highlight(cx),
            active: pressed,
            border: clear,
            shadows: Vec::new(),
            ink: Color::Default,
        },
        Variant::Glass => Paint {
            fill: ds::surface::glass(colors.elevated_surface_background, 0.92, cx),
            hover: ds::surface::glass(colors.elevated_surface_background, 0.98, cx),
            active: ds::surface::glass(colors.elevated_surface_background, 0.98, cx).blend(pressed),
            border: ds::surface::outline(cx),
            shadows: ds::elevation::float(cx),
            ink: Color::Default,
        },
    }
}

/// A button's outline. A button with a label is a pill; an icon button, and a button set into
/// a bar, takes the radius scale's `sm` corner; a button set into a sidebar row's fill is
/// concentric with it (spec 002, "Corners").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Pill,
    Rounded,
    /// In a sidebar row's actions: `Radii::row_action`.
    InRow,
}

/// A labelled button's text: the body size (`ds::text::body`), as the words beside it, at every
/// height but the large one, whose label is the interface size.
fn label_size(size: ButtonSize) -> LabelSize {
    match size {
        ButtonSize::Large => LabelSize::Default,
        _ => LabelSize::Small,
    }
}

/// A labelled button's icon: 16 px at a control's height, smaller with the button.
fn label_icon_size(size: ButtonSize) -> IconSize {
    match size {
        ButtonSize::Large | ButtonSize::Medium => IconSize::Medium,
        _ => IconSize::XSmall,
    }
}

/// An icon button's icon, which has no label beside it: 14 px in a control's square and a
/// strip's, 12 px in a row's, 16 px in the large square. The button's size decides it, so
/// every icon button of one size draws its icon alike.
fn icon_button_icon_size(size: ButtonSize) -> IconSize {
    match size {
        ButtonSize::Large => IconSize::Medium,
        ButtonSize::Medium | ButtonSize::Default => IconSize::Small,
        ButtonSize::Compact | ButtonSize::None => IconSize::XSmall,
    }
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type TooltipBuilder = Box<dyn Fn(&mut Window, &mut App) -> AnyView + 'static>;

/// A button's tooltip: what it says, or a builder from state; anchored under the button either
/// way (`crate::ds::tooltip`).
enum Tip {
    Content(ds::TipContent),
    Builder(TooltipBuilder),
}

/// What every button has: its id, look, size, state and handlers.
struct Base {
    id: ElementId,
    variant: Variant,
    size: ButtonSize,
    shape: Shape,
    disabled: bool,
    selected: bool,
    width: Option<DefiniteLength>,
    /// The least width, so buttons stacked in a column end on one edge ([`ds::control_button`]).
    min_width: Option<f32>,
    on_click: Option<ClickHandler>,
    tooltip: Option<Tip>,
    tab_index: Option<isize>,
    focus_handle: Option<FocusHandle>,
    cursor_style: CursorStyle,
    visible_on_hover: Option<SharedString>,
    aria_label: Option<SharedString>,
    /// More than the name, read after it: what a short label leaves to the text around it.
    aria_description: Option<SharedString>,
}

impl Base {
    fn new(id: ElementId, variant: Variant, size: ButtonSize, shape: Shape) -> Self {
        Self {
            id,
            variant,
            size,
            shape,
            disabled: false,
            selected: false,
            width: None,
            min_width: None,
            on_click: None,
            tooltip: None,
            tab_index: None,
            focus_handle: None,
            cursor_style: CursorStyle::PointingHand,
            visible_on_hover: None,
            aria_label: None,
            aria_description: None,
        }
    }

    /// The pill (or circle) with its paint, states and handlers; the caller adds the content.
    /// `paint` is the variant's, which the caller read its ink from.
    fn frame(self, paint: Paint, cx: &App) -> Stateful<Div> {
        let focused_border = cx.theme().colors().border_focused;
        let disabled = self.disabled;
        div()
            .id(self.id)
            .role(Role::Button)
            .when_some(self.aria_label, |this, label| this.aria_label(label))
            .when_some(self.aria_description, |this, description| {
                this.aria_description(description)
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .when_some(height(self.size), |this, h| this.h(px(h)))
            .when_some(self.width, |this, width| this.w(width))
            .when_some(self.min_width, |this, width| this.min_w(px(width)))
            .map(|this| match self.shape {
                Shape::Pill => this.rounded_full(),
                Shape::Rounded => this.rounded(px(ds::radii(cx).sm)),
                Shape::InRow => this.rounded(px(ds::radii(cx).row_action())),
            })
            .border_1()
            .border_color(paint.border)
            .bg(paint.fill)
            .shadow(paint.shadows)
            .text_color(paint.ink.color(cx))
            .when_some(self.tab_index, |this, index| {
                this.tab_index(index).tab_stop(!disabled)
            })
            .when_some(self.focus_handle, |this, handle| this.track_focus(&handle))
            .when(disabled, |this| this.opacity(0.64).cursor_not_allowed())
            .when(!disabled, |this| {
                let (hover, active) = (paint.hover, paint.active);
                this.cursor(self.cursor_style)
                    .hover(move |style| style.bg(hover))
                    .active(move |style| style.bg(active))
                    .focus_visible(move |style| style.border_color(focused_border))
            })
            .when_some(self.visible_on_hover, |this, group| {
                this.visible_on_hover(group)
            })
            .when_some(self.on_click.filter(|_| !disabled), |this, on_click| {
                this.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        on_click(event, window, cx)
                    })
            })
            .when_some(self.tooltip, |this, tooltip| {
                let anchor = ds::Anchor::new();
                // The recorder is placed against the button, so the button is positioned.
                let this = this.relative();
                match tooltip {
                    Tip::Content(content) => this.tooltip(anchor.builder(content)),
                    Tip::Builder(build) => this.tooltip(anchor.builder_fn(build)),
                }
                .child(anchor.element())
            })
    }
}

impl ds::Tipped for Button {
    fn tip(mut self, content: ds::TipContent) -> Self {
        self.base.tooltip = Some(Tip::Content(content));
        self
    }

    fn tip_fn(mut self, build: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base.tooltip = Some(Tip::Builder(Box::new(build)));
        self
    }
}

impl ds::Tipped for IconButton {
    fn tip(mut self, content: ds::TipContent) -> Self {
        self.base.tooltip = Some(Tip::Content(content));
        self
    }

    fn tip_fn(mut self, build: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base.tooltip = Some(Tip::Builder(Box::new(build)));
        self
    }
}

/// A text button: a pill holding an optional start icon, the label, a key binding and an
/// optional end icon. What `ds::button` makes.
#[derive(IntoElement)]
pub struct Button {
    base: Base,
    label: SharedString,
    label_color: Option<Color>,
    start_icon: Option<Icon>,
    end_icon: Option<Icon>,
    key_binding: Option<KeyBinding>,
    key_visible: bool,
    value: Option<SharedString>,
    label_hidden: bool,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        let label = label.into();
        let mut base = Base::new(id.into(), Variant::Ghost, ButtonSize::Default, Shape::Pill);
        base.aria_label = Some(label.clone());
        Self {
            base,
            label,
            label_color: None,
            start_icon: None,
            end_icon: None,
            key_binding: None,
            key_visible: true,
            value: None,
            label_hidden: false,
        }
    }

    /// The look, directly; `.style(ButtonStyle::…)` picks it from Zed's styles.
    pub fn variant(mut self, variant: Variant) -> Self {
        self.base.variant = variant;
        self
    }

    /// The outline: a pill unless the button sits in a bar.
    pub fn shape(mut self, shape: Shape) -> Self {
        self.base.shape = shape;
        self
    }

    /// The least width, in pixels. A ghost given one draws as an outline, so its frame shows.
    pub fn min_width(mut self, width: f32) -> Self {
        self.base.min_width = Some(width);
        self
    }

    pub fn color(mut self, color: impl Into<Option<Color>>) -> Self {
        self.label_color = color.into();
        self
    }

    pub fn start_icon(mut self, icon: impl Into<Option<Icon>>) -> Self {
        self.start_icon = icon.into();
        self
    }

    pub fn end_icon(mut self, icon: impl Into<Option<Icon>>) -> Self {
        self.end_icon = icon.into();
        self
    }

    /// The keys that do what the button does, after its label.
    pub fn key_binding(mut self, key_binding: impl Into<Option<KeyBinding>>) -> Self {
        self.key_binding = key_binding.into();
        self
    }

    /// Whether the key binding shows. Hidden, it keeps its place, so the button is one width
    /// whether or not its key does anything now: a button whose key came and went (a confirm
    /// disabled while it waits, then enabled) grew and pushed what was beside it under the
    /// pointer (constitution V). Pass the key in every state and say here whether it is taken.
    /// A hidden key keeps the room it would take shown, so pass one already resolved
    /// (`ds::key_in_context`): an action's key bound to nothing shows as nothing, but hidden it
    /// keeps the gap before it.
    pub fn key_visible(mut self, visible: bool) -> Self {
        self.key_visible = visible;
        self
    }

    /// What a control is set to, after its label in the accent ("Sort Status", "Filters 2"):
    /// a toolbar's control chip (`ds::chip_button`).
    pub fn value(mut self, value: impl Into<Option<SharedString>>) -> Self {
        self.value = value.into();
        self
    }

    /// Leaves the label out where there is no room for it (a toolbar's chip in a narrow tab):
    /// the start icon says what the control is, what it is set to still shows, and its tooltip
    /// names it. A button with no start icon keeps its label, which is all it has.
    pub fn label_hidden(mut self, hidden: bool) -> Self {
        self.label_hidden = hidden;
        self
    }

    /// What a screen reader says after the label: the whole of what a short label leaves to
    /// the text beside it (WCAG 1.3.1), such as what else a merge undoes.
    pub fn aria_description(mut self, description: impl Into<SharedString>) -> Self {
        self.base.aria_description = Some(description.into());
        self
    }
}

impl Toggleable for Button {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.base.selected = selected;
        self
    }
}

impl Disableable for Button {
    fn disabled(mut self, disabled: bool) -> Self {
        self.base.disabled = disabled;
        self
    }
}

impl Clickable for Button {
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.base.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(mut self, cursor_style: CursorStyle) -> Self {
        self.base.cursor_style = cursor_style;
        self
    }
}

impl FixedWidth for Button {
    fn width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.base.width = Some(width.into());
        self
    }

    fn full_width(mut self) -> Self {
        self.base.width = Some(relative(1.));
        self
    }
}

impl ButtonCommon for Button {
    fn id(&self) -> &ElementId {
        &self.base.id
    }

    fn style(mut self, style: ButtonStyle) -> Self {
        self.base.variant = style.into();
        self
    }

    fn size(mut self, size: ButtonSize) -> Self {
        self.base.size = size;
        self
    }

    fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base.tooltip = Some(Tip::Builder(Box::new(tooltip)));
        self
    }

    fn tab_index(mut self, tab_index: impl Into<isize>) -> Self {
        self.base.tab_index = Some(tab_index.into());
        self
    }

    fn layer(self, _elevation: ElevationIndex) -> Self {
        self
    }

    fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.base.focus_handle = Some(focus_handle.clone());
        self
    }
}

impl VisibleOnHover for Button {
    fn visible_on_hover(mut self, group_name: impl Into<SharedString>) -> Self {
        self.base.visible_on_hover = Some(group_name.into());
        self
    }
}

impl RenderOnce for Button {
    fn render(mut self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        // A button wider than its label shows the frame it is aligned by: a ghost's label would
        // float in an edge nobody sees.
        if self.base.min_width.is_some() && self.base.variant == Variant::Ghost {
            self.base.variant = Variant::Outline;
        }
        let size = self.base.size;
        let paint = paint(self.base.variant, self.base.selected, cx);
        let painted = paint.ink;
        let ink = self.label_color.unwrap_or(painted);
        // Ink on solid fills always; a caller's colour only on the quiet variants.
        let ink = match self.base.variant {
            Variant::Primary | Variant::Destructive => painted,
            _ => ink,
        };
        // Icons at the label's scale and, as Tower's, at 80 % of its ink.
        let icon_ink = Color::Custom(ink.color(cx).opacity(0.8));
        let icon = |icon: Icon| icon.size(label_icon_size(size)).color(icon_ink);
        // A trailing icon is a chevron or a mark, not a picture: a step smaller.
        let end_icon = |icon: Icon| icon.size(IconSize::XSmall).color(icon_ink);
        // A key on a solid fill takes the fill's ink, a little quieter; elsewhere its own.
        let key_ink = match self.base.variant {
            Variant::Primary | Variant::Destructive => {
                Some(Color::Custom(painted.color(cx).opacity(0.72)))
            }
            _ => None,
        };
        let pad = inset(size);
        // A full-width button with keys reads as a launcher: its label at the start, its keys
        // at the end. Without keys its content stays centred.
        let spread = self.base.width.is_some() && self.key_binding.is_some();
        let label = (!(self.label_hidden && self.start_icon.is_some())).then(|| {
            Label::new(self.label)
                .color(ink)
                .weight(ds::text::weight::BODY)
                .size(label_size(size))
        });
        // With its label left out and nothing set, the button is its icon alone.
        let says = label.is_some() || self.value.is_some() || self.key_binding.is_some();
        self.base.frame(paint, cx).child(
            h_flex()
                .when(spread, |content| content.w_full())
                .px(px(pad - 1.))
                .gap(px(match size {
                    ButtonSize::Large | ButtonSize::Medium => ds::space::SM,
                    _ => ds::space::XS,
                }))
                .children(self.start_icon.map(icon))
                .when(says, |content| {
                    content.child(
                        h_flex()
                            .debug_selector(|| "button-label".into())
                            .when(spread, |label| label.flex_1())
                            .gap(px(ds::space::SM))
                            .justify_between()
                            .children(label)
                            .children(self.value.map(|value| {
                                Label::new(value)
                                    .color(Color::Accent)
                                    .weight(ds::text::weight::BODY)
                                    .size(label_size(size))
                            }))
                            // One size for every button's keys, a step under its label,
                            // muted; Zed's own default is its larger body size.
                            // Laid out whether or not it shows (`key_visible`).
                            .children(self.key_binding.map(|key| {
                                let key = key.size(rems_from_px(ds::text::KEY_HINT));
                                let key = match key_ink {
                                    Some(ink) => key.color(ink),
                                    None => key,
                                };
                                // Shown, the key as Zed draws it: one bound to nothing is
                                // `display: none` and takes no gap. Hidden, it sits in an
                                // invisible slot of its own width.
                                if self.key_visible {
                                    key.into_any_element()
                                } else {
                                    h_flex()
                                        .flex_none()
                                        .invisible()
                                        .child(key)
                                        .into_any_element()
                                }
                            })),
                    )
                })
                .children(self.end_icon.map(end_icon)),
        )
    }
}

/// An icon button: one icon in a square of the radius scale's small corner, Zed's 22 px size
/// (`size::BAR_BUTTON`) as a text button is, which every strip, toolbar and floating bar holds
/// with room around its fill; a row's is smaller (`ds::row_icon_button`).
#[derive(IntoElement)]
pub struct IconButton {
    base: Base,
    icon: IconName,
    icon_size: Option<IconSize>,
    icon_color: Option<Color>,
    selected_icon: Option<IconName>,
    /// The dot's colour; what it means is the button's accessible description.
    indicator: Option<Color>,
    indicator_border_color: Option<Hsla>,
}

/// The ring an icon button's indicator dot is parted from its icon by: a hairline, as Zed's
/// `Indicator` draws its border (`border_1`). The ringed dot sits as Zed's `IconWithIndicator`
/// sets it, the dot's own edge on the icon's lower right corner and only the ring past it, so
/// the ring is also how far it overhangs. Zed's icon-button ring is 2 px, which on a 14 px icon
/// cut a pale gap into the icon's strokes; Studio takes the 1 px one.
const INDICATOR_RING: f32 = ds::size::HAIRLINE;

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: IconName) -> Self {
        Self {
            base: Base::new(
                id.into(),
                Variant::Ghost,
                ButtonSize::Default,
                Shape::Rounded,
            ),
            icon,
            icon_size: None,
            icon_color: None,
            selected_icon: None,
            indicator: None,
            indicator_border_color: None,
        }
    }

    /// A status dot ([`ds::dot`]) at the icon's lower right, as Zed's
    /// `IconButton::indicator`: something here asks to be looked at. `description` says why,
    /// as the button's accessible description, so a screen reader hears what the dot shows
    /// (WCAG 1.1.1); the tooltip should say it too.
    pub fn indicator(mut self, color: Color, description: impl Into<SharedString>) -> Self {
        self.indicator = Some(color);
        self.base.aria_description = Some(description.into());
        self
    }

    /// The ring around the indicator, in the fill the button sits on (Zed's
    /// `indicator_border_color`), so the dot stands apart from the icon's strokes; `None` on a
    /// surface with no fill of its own (glass), where no colour would match it.
    pub fn indicator_border_color(mut self, color: Option<Hsla>) -> Self {
        self.indicator_border_color = color;
        self
    }

    pub fn variant(mut self, variant: Variant) -> Self {
        self.base.variant = variant;
        self
    }

    /// An icon size other than the one the button's size gives it, for the one role that has
    /// one (`ds::sheet_close_button`); no view sets it.
    pub(crate) fn icon_size(mut self, size: IconSize) -> Self {
        self.icon_size = Some(size);
        self
    }

    pub fn icon_color(mut self, color: Color) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// The icon shown while toggled on.
    pub fn selected_icon(mut self, icon: impl Into<Option<IconName>>) -> Self {
        self.selected_icon = icon.into();
        self
    }

    /// The name a screen reader says; the tooltip's text is not read.
    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.base.aria_label = Some(label.into());
        self
    }
}

impl Toggleable for IconButton {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.base.selected = selected;
        self
    }
}

impl Disableable for IconButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.base.disabled = disabled;
        self
    }
}

impl Clickable for IconButton {
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.base.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(mut self, cursor_style: CursorStyle) -> Self {
        self.base.cursor_style = cursor_style;
        self
    }
}

impl ButtonCommon for IconButton {
    fn id(&self) -> &ElementId {
        &self.base.id
    }

    fn style(mut self, style: ButtonStyle) -> Self {
        self.base.variant = style.into();
        self
    }

    fn size(mut self, size: ButtonSize) -> Self {
        self.base.size = size;
        self
    }

    fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base.tooltip = Some(Tip::Builder(Box::new(tooltip)));
        self
    }

    fn tab_index(mut self, tab_index: impl Into<isize>) -> Self {
        self.base.tab_index = Some(tab_index.into());
        self
    }

    fn layer(self, _elevation: ElevationIndex) -> Self {
        self
    }

    fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.base.focus_handle = Some(focus_handle.clone());
        self
    }
}

impl VisibleOnHover for IconButton {
    fn visible_on_hover(mut self, group_name: impl Into<SharedString>) -> Self {
        self.base.visible_on_hover = Some(group_name.into());
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let selected = self.base.selected;
        let paint = paint(self.base.variant, selected, cx);
        let painted = paint.ink;
        let color = match self.base.variant {
            Variant::Primary | Variant::Destructive => painted,
            _ if selected => self.icon_color.unwrap_or(painted),
            _ => self.icon_color.unwrap_or(Color::Muted),
        };
        let icon = match (selected, self.selected_icon) {
            (true, Some(icon)) => icon,
            _ => self.icon,
        };
        let side = height(self.base.size);
        let icon_size = self
            .icon_size
            .unwrap_or_else(|| icon_button_icon_size(self.base.size));
        let icon_id = self.base.id.clone();
        let indicator = self.indicator.map(|dot| {
            let id = self.base.id.clone();
            div()
                .debug_selector(move || format!("{id}-indicator"))
                .absolute()
                .bottom(px(-INDICATOR_RING))
                .right(px(-INDICATOR_RING))
                .size(px(ds::size::DOT + 2. * INDICATOR_RING))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .when_some(self.indicator_border_color, |ring, color| ring.bg(color))
                .child(ds::dot(dot))
        });
        self.base
            .frame(paint, cx)
            .when_some(side, |this, side| this.w(px(side)))
            .child(
                div()
                    .debug_selector(move || format!("{icon_id}-icon"))
                    .relative()
                    .child(Icon::new(icon).size(icon_size).color(color))
                    .children(indicator),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use crate::ds;

    struct Probe;

    impl gpui::Render for Probe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use ui::prelude::*;
            v_flex()
                .items_start()
                // First: its button's label shares the selector `button-label`, and the last
                // drawn holds it.
                .child(
                    ds::float_bar("bar", cx)
                        .debug_selector(|| "float-bar".into())
                        .child(
                            div()
                                .debug_selector(|| "bar-button".into())
                                .child(ds::bar_button("fit", "Fit")),
                        )
                        .child(
                            div()
                                .debug_selector(|| "bar-icon-button".into())
                                .child(ds::icon_button("zoom", ui::IconName::Plus)),
                        ),
                )
                // Each size by its role. Before `button`, whose label the test measures.
                .child(
                    div()
                        .debug_selector(|| "rounded-button".into())
                        .child(ds::bar_button("bt", "Views")),
                )
                .child(
                    div()
                        .debug_selector(|| "row-button".into())
                        .child(ds::row_button("r", "Show all")),
                )
                .child(
                    div()
                        .debug_selector(|| "row-icon-button".into())
                        .child(ds::row_icon_button("ri", ui::IconName::Copy)),
                )
                .child(
                    div()
                        .debug_selector(|| "inline-icon-button".into())
                        .child(ds::inline_icon_button("ii", ui::IconName::Close)),
                )
                .child(
                    div()
                        .debug_selector(|| "icon-button".into())
                        .child(ds::icon_button("x", ui::IconName::Close)),
                )
                .child(
                    div()
                        .debug_selector(|| "button".into())
                        .child(ds::button("b", "Views")),
                )
                .child(
                    div()
                        .debug_selector(|| "field".into())
                        .child(ds::field_frame(false, cx).w(px(200.))),
                )
                .child(
                    div()
                        .debug_selector(|| "pill-button".into())
                        .child(ds::pill_button("p", ui::IconName::Close, Color::Muted, cx)),
                )
                .child(
                    div()
                        .debug_selector(|| "icon-tile".into())
                        .child(ds::icon_tile(ui::IconName::Table, cx)),
                )
                .child(
                    div()
                        .debug_selector(|| "segment".into())
                        .child(ds::segment("s", "All", true, cx)),
                )
                .child(
                    div()
                        .debug_selector(|| "header-cell".into())
                        .child(ds::header_cell(Some(ui::IconName::Hash), "count", false)),
                )
                .child(
                    div()
                        .debug_selector(|| "data-cell".into())
                        .child(ds::data_cell().child(ds::text::body("12"))),
                )
        }
    }

    /// The property and control parts, apart from `Probe`: a chip's button is a `Button`,
    /// whose label carries the selector `Probe`'s button is measured by.
    struct PartsProbe;

    impl gpui::Render for PartsProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use ui::prelude::*;
            div()
                // A field's row: the field and a control button, and a command to copy.
                .child(
                    div().w(gpui::px(320.)).child(
                        ds::field_row(
                            ds::field_frame(false, cx).debug_selector(|| "row-field".into()),
                            [ds::button("row-button", "Connect")],
                        )
                        .debug_selector(|| "field-row".into()),
                    ),
                )
                .child(
                    h_flex().child(
                        div()
                            .debug_selector(|| "control-button".into())
                            .child(ds::control_button(ds::button("control-button", "Connect"))),
                    ),
                )
                .child(
                    div().w(gpui::px(320.)).child(
                        ds::command_field(
                            "probe-command",
                            "omnigraph branch create --from main review",
                            cx,
                        )
                        .debug_selector(|| "command-field".into()),
                    ),
                )
                .child(
                    div().w(gpui::px(240.)).child(
                        ds::property_row(ui::IconName::Clock, "born", ds::size::FIELD_LABEL)
                            .debug_selector(|| "property-row".into())
                            .child(
                                ds::property_value().child(
                                    div()
                                        .debug_selector(|| "value-box".into())
                                        .child(ds::value_text("1985-01-11", cx)),
                                ),
                            ),
                    ),
                )
                // In a row, so the chip's box is its own width, not the column's.
                .child(
                    h_flex().child(
                        div().debug_selector(|| "control-chip".into()).child(
                            ds::control_chip(
                                "chip",
                                div().debug_selector(|| "chip-button".into()).child(
                                    ds::chip_button(
                                        "chip-button",
                                        ui::IconName::Filter,
                                        "Filters",
                                        Some("2".into()),
                                    ),
                                ),
                            )
                            .on_clear("Clear the filters", |_, _, _| {}),
                        ),
                    ),
                )
                // A relationship's header over its neighbours' rows.
                .child(
                    div().w(gpui::px(240.)).child(
                        v_flex()
                            .child(
                                ds::fold_row("fold", "knows → Person", true, cx)
                                    .debug_selector(|| "fold-row".into())
                                    .child(ds::text::meta("4")),
                            )
                            .child(
                                div().debug_selector(|| "neighbour".into()).child(
                                    ds::SidebarRow::new("neighbour", "Barbara Dahl")
                                        .flush()
                                        .start(crate::type_mark(
                                            "Person",
                                            "Barbara Dahl",
                                            &crate::TypeTints::default(),
                                            cx,
                                        )),
                                ),
                            ),
                    ),
                )
                .child(
                    div().w(gpui::px(240.)).child(
                        ds::property_row(ui::IconName::Check, "active", ds::size::FIELD_LABEL)
                            .debug_selector(|| "switch-row".into())
                            .child(ds::property_value().child(
                                div().debug_selector(|| "switch".into()).child(ds::switch(
                                    "s",
                                    ui::ToggleState::Selected,
                                    cx,
                                )),
                            )),
                    ),
                )
                // A list that wraps keeps its first line level with its label.
                .child(
                    div().w(gpui::px(200.)).child(
                        ds::property_row(
                            ui::IconName::CaseSensitive,
                            "tags",
                            ds::size::FIELD_LABEL,
                        )
                        .debug_selector(|| "list-row".into())
                        .child(
                            ds::property_value().child(
                                ds::value_list()
                                    .child(
                                        div()
                                            .debug_selector(|| "first-tag".into())
                                            .child(ds::value_text("databases", cx)),
                                    )
                                    .child(ds::value_text("security", cx))
                                    .child(ds::value_text("graphs", cx)),
                            ),
                        ),
                    ),
                )
        }
    }

    /// A property row holds its boxed value with room above and below; a control chip is a
    /// button's height with its button filling it from its start, so its label is as far in as
    /// a button's, and the "+" after a list of values is a value's height.
    #[gpui::test]
    fn property_and_control_parts_draw_at_their_sizes(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| PartsProbe);
        cx.run_until_parked();
        let bounds = |cx: &mut VisualTestContext, selector| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} was not drawn"))
        };
        assert_eq!(
            f32::from(bounds(cx, "property-row").size.height),
            ds::size::PROPERTY_ROW
        );
        assert_eq!(
            f32::from(bounds(cx, "value-box").size.height),
            ds::size::VALUE
        );
        // A field and its buttons are one height: a control's (spec 002, "Corners").
        for part in ["field-row", "row-field", "control-button", "command-field"] {
            assert_eq!(
                f32::from(bounds(cx, part).size.height),
                ds::size::CONTROL,
                "{part} is a control's height"
            );
        }
        let chip = bounds(cx, "control-chip");
        let chip_button = bounds(cx, "chip-button");
        assert_eq!(f32::from(chip.size.height), ds::size::BAR_BUTTON);
        assert_eq!(
            chip_button.size.height, chip.size.height,
            "the button fills its chip"
        );
        assert_eq!(chip_button.origin, chip.origin, "from the chip's start");
        let clear = bounds(cx, "chip-clear");
        assert_eq!(f32::from(clear.size.height), ds::size::ROW_BUTTON);
        assert_eq!(
            f32::from(chip.right() - clear.right()),
            ds::PILL_BUTTON_GAP,
            "the clear button inside the chip's round end"
        );
        // A group's header and its neighbours are rows of one height, on one edge.
        let fold = bounds(cx, "fold-row");
        let neighbour = bounds(cx, "neighbour");
        assert_eq!(f32::from(fold.size.height), ds::size::SIDEBAR_ROW);
        assert_eq!(f32::from(neighbour.size.height), ds::size::SIDEBAR_ROW);
        assert_eq!(
            fold.left(),
            neighbour.left(),
            "a flush row on its panel's margin"
        );
        assert_eq!(neighbour.top(), fold.bottom());
        // A switch, shorter than a boxed value, sits level with its label too.
        let row = bounds(cx, "switch-row");
        let switch = bounds(cx, "switch");
        assert_eq!(
            f32::from(switch.top() - row.top()),
            f32::from(row.bottom() - switch.bottom()),
            "a switch centred in its row"
        );
        let list = bounds(cx, "list-row");
        let first = bounds(cx, "first-tag");
        assert!(
            f32::from(list.size.height) > ds::size::PROPERTY_ROW,
            "the list wraps"
        );
        assert_eq!(
            f32::from(first.top() - list.top()),
            (ds::size::PROPERTY_ROW - ds::size::VALUE) / 2.,
            "its first line level with the label"
        );
    }

    struct PillProbe {
        field: gpui::FocusHandle,
        outer: gpui::FocusHandle,
        pressed: usize,
        outer_clicks: usize,
    }

    impl gpui::Render for PillProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use ui::prelude::*;
            // A focusable surface around a field and a pill button, as a table around its
            // filter pill.
            div()
                .id("outer")
                .size_full()
                .track_focus(&self.outer)
                .on_click(cx.listener(|this, _, _, _| this.outer_clicks += 1))
                .child(div().id("field").size_8().track_focus(&self.field))
                .child(
                    ds::pill_button("p", ui::IconName::Check, Color::Accent, cx)
                        .debug_selector(|| "pill".into())
                        .on_click(cx.listener(|this, _, _, _| this.pressed += 1)),
                )
                .child(
                    div().debug_selector(|| "text-button".into()).child(
                        ds::button("t", "Apply")
                            .on_click(cx.listener(|this, _, _, _| this.pressed += 10)),
                    ),
                )
        }
    }

    /// Pressing a pill's button, or a text button, leaves the focus in the field and the click
    /// with the button, as Zed's buttons do.
    #[gpui::test]
    fn a_pressed_button_keeps_the_focus_and_the_click(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (probe, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, cx| PillProbe {
            field: cx.focus_handle(),
            outer: cx.focus_handle(),
            pressed: 0,
            outer_clicks: 0,
        });
        let field = probe.read_with(cx, |probe, _| probe.field.clone());
        cx.update(|window, cx| window.focus(&field, cx));
        cx.run_until_parked();
        for selector in ["pill", "text-button"] {
            let bounds = cx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} was drawn"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        }
        probe.read_with(cx, |probe, _| {
            assert_eq!((probe.pressed, probe.outer_clicks), (11, 0));
        });
        cx.update(|window, _| assert!(field.is_focused(window), "the field kept the focus"));
    }

    /// The design system's controls draw at their tokens: a button at a bar button's height
    /// with its content 8 px in, a pill and a rounded button alike, an icon button a square of
    /// that height, a field a control's height, a pill button round in a pill, a floating bar's
    /// buttons inside its border, and each button role at its size, an icon button's icon
    /// following that size.
    #[gpui::test]
    fn controls_draw_at_their_sizes(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| Probe);
        cx.run_until_parked();
        let bounds = |cx: &mut VisualTestContext, selector| {
            cx.debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} was not drawn"))
        };
        let button = bounds(cx, "button");
        // A label alone: what the inset is measured to.
        let content = bounds(cx, "button-label");
        assert_eq!(f32::from(button.size.height), ds::size::BAR_BUTTON);
        assert_eq!(f32::from(content.origin.x - button.origin.x), ds::space::MD);
        assert_eq!(
            f32::from(button.right() - content.right()),
            ds::space::MD,
            "the inset is even"
        );
        // The same label with the scale's corner: the same box, only its corner differs.
        assert_eq!(
            bounds(cx, "rounded-button").size,
            button.size,
            "a pill and a rounded button match"
        );
        let icon = bounds(cx, "icon-button");
        assert_eq!(f32::from(icon.size.height), ds::size::BAR_BUTTON);
        assert_eq!(icon.size.width, icon.size.height, "a square");
        assert_eq!(
            f32::from(bounds(cx, "field").size.height),
            ds::size::CONTROL
        );
        let pill = bounds(cx, "pill-button");
        assert_eq!(
            f32::from(pill.size.height),
            ds::size::PILL - 2. * ds::PILL_BUTTON_GAP
        );
        let bar = bounds(cx, "float-bar");
        assert_eq!(f32::from(bar.size.height), ds::size::CONTROL);
        for selector in ["bar-button", "bar-icon-button"] {
            let button = bounds(cx, selector);
            assert_eq!(
                f32::from(button.size.height),
                ds::size::BAR_BUTTON,
                "{selector}"
            );
            // Inside the bar's 1 px border, the same distance from its top and bottom.
            assert_eq!(
                f32::from(button.top() - bar.top()),
                f32::from(bar.bottom() - button.bottom()),
                "{selector}"
            );
            assert!(button.top() >= bar.top() + gpui::px(1.), "{selector}");
        }
        for (selector, side) in [
            ("row-button", ds::size::ROW_BUTTON),
            ("row-icon-button", ds::size::ROW_BUTTON),
        ] {
            assert_eq!(
                f32::from(bounds(cx, selector).size.height),
                side,
                "{selector}"
            );
        }
        // A tile is a square; a segment a bar button's height, raised or not; a grid's cells
        // a header's and a row's.
        let tile = bounds(cx, "icon-tile");
        assert_eq!(f32::from(tile.size.height), ds::size::ICON_TILE);
        assert_eq!(tile.size.width, tile.size.height, "a square");
        for (selector, side) in [
            ("segment", ds::size::BAR_BUTTON),
            ("header-cell", ds::size::HEADER),
            ("data-cell", ds::size::ROW),
        ] {
            assert_eq!(
                f32::from(bounds(cx, selector).size.height),
                side,
                "{selector}"
            );
        }
        let row_icon = bounds(cx, "row-icon-button");
        assert_eq!(row_icon.size.width, row_icon.size.height, "a square");
        assert!(
            f32::from(bounds(cx, "inline-icon-button").size.height) < ds::size::ROW_BUTTON,
            "a tab's icon has no square beyond itself"
        );
        // `IconSize` has no `Debug`.
        use ui::{ButtonSize, IconSize};
        for (size, icon) in [
            (ButtonSize::Large, IconSize::Medium),
            (ButtonSize::Medium, IconSize::Small),
            (ButtonSize::Default, IconSize::Small),
            (ButtonSize::Compact, IconSize::XSmall),
            (ButtonSize::None, IconSize::XSmall),
        ] {
            assert!(super::icon_button_icon_size(size) == icon);
        }
    }

    /// Zed's styles pick Tower's variants: the quiet ones stay quiet, a tint is the action.
    #[test]
    fn zed_styles_pick_the_variants() {
        use super::Variant;
        use ui::{ButtonStyle, TintColor};
        assert_eq!(Variant::from(ButtonStyle::Subtle), Variant::Ghost);
        assert_eq!(Variant::from(ButtonStyle::Filled), Variant::Primary);
        assert_eq!(Variant::from(ButtonStyle::Outlined), Variant::Outline);
        assert_eq!(
            Variant::from(ButtonStyle::Tinted(TintColor::Accent)),
            Variant::Primary
        );
        assert_eq!(
            Variant::from(ButtonStyle::Tinted(TintColor::Error)),
            Variant::Destructive
        );
    }

    /// A button is one width whether its key shows or not (`key_visible`): hidden, the key
    /// keeps its place, so a button whose key comes and goes moves nothing beside it (spec 054,
    /// the review's confirm). The widths come from the row's own layout, so this holds in every
    /// build profile.
    #[gpui::test]
    fn a_hidden_key_keeps_its_place(cx: &mut TestAppContext) {
        struct Keyed(std::rc::Rc<std::cell::RefCell<Vec<gpui::Bounds<gpui::Pixels>>>>);
        impl gpui::Render for Keyed {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use std::rc::Rc;
                use ui::prelude::*;
                let key = || {
                    ui::KeyBinding::from_keystrokes(
                        Rc::from(vec![gpui::KeybindingKeystroke::from_keystroke(
                            gpui::Keystroke::parse("enter").unwrap(),
                        )]),
                        false,
                    )
                };
                let drawn = self.0.clone();
                h_flex()
                    .items_start()
                    .on_children_prepainted(move |bounds, _, _| *drawn.borrow_mut() = bounds)
                    .child(ds::button("shown", "Merge").key_binding(key()))
                    .child(
                        ds::button("hidden", "Merge")
                            .key_binding(key())
                            .key_visible(false)
                            .disabled(true),
                    )
                    .child(ds::button("none", "Merge"))
            }
        }
        cx.update(studio_theme::init_test);
        let drawn = std::rc::Rc::<std::cell::RefCell<Vec<_>>>::default();
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| Keyed(drawn.clone()));
        cx.run_until_parked();
        let widths: Vec<f32> = drawn
            .borrow()
            .iter()
            .map(|b| f32::from(b.size.width))
            .collect();
        assert_eq!(widths.len(), 3);
        assert_eq!(widths[0], widths[1], "hidden, the key keeps its place");
        assert!(widths[1] > widths[2], "a key takes room: {widths:?}");
    }

    /// Rows a list highlights, and a property row led by a mark (spec 054's outline and record).
    struct RowsProbe;

    impl gpui::Render for RowsProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use ui::prelude::*;
            let long = "A sentence long enough to wrap onto several lines in a narrow column, \
                        and then some more words after it so that it wraps again.";
            let row = crate::PropertyRow::new(
                "brief",
                Some(&serde_json::json!(long)),
                Some(&serde_json::json!(format!("{long} Changed."))),
            );
            v_flex()
                .w(px(320.))
                .child(
                    v_flex()
                        .child(ds::list_row(
                            div()
                                .debug_selector(|| "row-selected".into())
                                .id("selected")
                                .h(px(ds::size::ROW)),
                            true,
                            cx,
                        ))
                        .child(ds::list_row(
                            div()
                                .debug_selector(|| "row-hovered".into())
                                .id("hovered")
                                .h(px(ds::size::ROW)),
                            false,
                            cx,
                        )),
                )
                .child(
                    v_flex()
                        .child(
                            div()
                                .debug_selector(|| "sidebar-lit".into())
                                .child(ds::SidebarRow::new("lit", "agent/feed").selected(true)),
                        )
                        .child(
                            div().debug_selector(|| "sidebar-next".into()).child(
                                ds::SidebarRow::new("next", "design/rows")
                                    .end(ds::sidebar_count("1 h ago"))
                                    .actions(
                                        div()
                                            .debug_selector(|| "sidebar-action".into())
                                            .child(ds::row_action_button("switch", "Switch")),
                                    ),
                            ),
                        ),
                )
                .child(
                    crate::property_row_led(
                        &row,
                        crate::ChangeKind::Changed,
                        None,
                        Some(
                            div()
                                .debug_selector(|| "lead".into())
                                .child(ds::dot(Color::Accent))
                                .into_any_element(),
                        ),
                        cx,
                    )
                    .debug_selector(|| "led-row".into()),
                )
        }
    }

    /// Two rows of a list keep `space::ROW_GAP` between their fills, so a selected row and a
    /// hovered one beside it never read as one; and a selected row is clearly darker than a
    /// hovered one (spec 054: the outline's two looked alike).
    #[gpui::test]
    fn rows_keep_apart_and_selection_outweighs_hover(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| RowsProbe);
        cx.run_until_parked();
        let selected = cx.debug_bounds("row-selected").expect("drawn");
        let hovered = cx.debug_bounds("row-hovered").expect("drawn");
        assert_eq!(f32::from(selected.size.height), ds::size::ROW);
        assert_eq!(
            f32::from(hovered.top() - selected.bottom()),
            ds::space::ROW_GAP,
            "the fills keep apart"
        );
        cx.update(|_, cx| {
            let (selected, hover) = (ds::surface::selected_document(cx), ds::surface::hover(cx));
            assert!(
                selected.a >= 1.5 * hover.a,
                "selection {} outweighs hover {}",
                selected.a,
                hover.a
            );
        });
    }

    /// A sidebar row keeps its pitch and draws its fill `space::ROW_GAP` clear of the next
    /// row's, as a list row does, so the selected row and a hovered one beside it never meet;
    /// a button in its actions sits as far in from the fill's end as from its top, concentric
    /// with the fill's corner (the Branches panel's lit row ran into a hovered one, under a
    /// shadow that blurred its edge).
    #[gpui::test]
    fn sidebar_rows_keep_apart_and_set_their_actions_concentric(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| RowsProbe);
        cx.run_until_parked();
        let mut bounds = |name: &'static str| cx.debug_bounds(name).expect(name);
        let (lit, next) = (bounds("sidebar-lit"), bounds("sidebar-next"));
        assert_eq!(
            f32::from(lit.size.height),
            ds::size::SIDEBAR_ROW,
            "the pitch"
        );
        assert_eq!(
            f32::from(next.size.height),
            ds::size::SIDEBAR_ROW,
            "the pitch"
        );
        let (lit_fill, next_fill) = (bounds("lit-fill"), bounds("next-fill"));
        assert_eq!(
            f32::from(next_fill.top() - lit_fill.bottom()),
            ds::space::ROW_GAP,
            "the fills keep apart"
        );
        // The actions show under the pointer.
        cx.simulate_mouse_move(next_fill.center(), None, gpui::Modifiers::none());
        cx.run_until_parked();
        let action = cx
            .debug_bounds("sidebar-action")
            .expect("shown under the pointer");
        assert_eq!(f32::from(action.size.height), ds::size::ROW_BUTTON);
        assert_eq!(
            f32::from(action.top() - next_fill.top()),
            ds::space::ROW_ACTION,
            "from the fill's top"
        );
        assert_eq!(
            f32::from(next_fill.right() - action.right()),
            ds::space::ROW_ACTION,
            "and as far from its end"
        );
    }

    /// A property row's lead (a changed property's dot) is centred on its name's line, at any
    /// text size, and stays on the first line when the value wraps to several (spec 054: the
    /// record's dot sat low, set by a fixed offset).
    #[gpui::test]
    fn a_lead_is_centred_on_the_first_line_of_its_name(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| RowsProbe);
        let mut heights = Vec::new();
        for rem in [16., 22.] {
            cx.update(|window, _| {
                window.set_rem_size(gpui::px(rem));
                window.refresh();
            });
            cx.run_until_parked();
            let lead = cx.debug_bounds("lead").expect("drawn");
            let name = cx.debug_bounds("property-name").expect("drawn");
            let row = cx.debug_bounds("led-row").expect("drawn");
            let middle = |b: gpui::Bounds<gpui::Pixels>| f32::from(b.top() + b.size.height / 2.);
            assert!(
                (middle(lead) - middle(name)).abs() <= 0.5,
                "at {rem} px a rem, the lead's middle {} and the name's {}",
                middle(lead),
                middle(name)
            );
            assert!(
                row.size.height > name.size.height * 2.,
                "the value wraps: {:?} under a name {:?} tall",
                row.size.height,
                name.size.height
            );
            heights.push(name.size.height);
        }
        assert!(heights[1] > heights[0], "the text grew: {heights:?}");
    }

    /// An icon button's indicator: a dot of `size::DOT` in a hairline ring, the dot's edge on
    /// the icon's lower right corner and only the ring past it, as Zed's `IconWithIndicator`
    /// sets its dot; before, a 7 px dot in a 2 px ring, 11 px across on a 14 px icon.
    #[gpui::test]
    fn an_indicator_is_a_dot_in_a_hairline_ring_on_the_icons_corner(cx: &mut TestAppContext) {
        struct Ringed;
        impl gpui::Render for Ringed {
            fn render(
                &mut self,
                _window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                use ui::prelude::*;
                div().p(px(ds::space::LG)).child(
                    ds::icon_button("ringed", ui::IconName::GitBranch)
                        .indicator(Color::Accent, "A branch besides main")
                        .indicator_border_color(Some(ds::surface::status_bar(cx))),
                )
            }
        }
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| Ringed);
        cx.run_until_parked();
        let ring = cx.debug_bounds("ringed-indicator").expect("drawn");
        let icon = cx.debug_bounds("ringed-icon").expect("drawn");
        let side = ds::size::DOT + 2. * ds::size::HAIRLINE;
        assert_eq!(f32::from(ring.size.width), side);
        assert_eq!(f32::from(ring.size.height), side);
        assert_eq!(f32::from(ring.right() - icon.right()), ds::size::HAIRLINE);
        assert_eq!(f32::from(ring.bottom() - icon.bottom()), ds::size::HAIRLINE);
    }

    /// A row of pills that clips, as the agent composer's does (model, access): its clip is at
    /// its own box, so a pill drawing its outline a ring outside its box must sit a ring inside
    /// the row, top, bottom and ends. A plain clipping row sized to its pills cuts their
    /// outlines; a control strip does not.
    struct StripProbe;

    impl gpui::Render for StripProbe {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            use ui::prelude::*;
            let pills = |prefix: &'static str| {
                [("model", "Sonnet 5.5"), ("access", "Ask first")].map(|(id, label)| {
                    div()
                        .debug_selector(move || format!("{prefix}-{id}"))
                        .child(ds::value_select(format!("{prefix}-{id}"), label))
                })
            };
            let row = |strip: gpui::Div, prefix: &'static str| {
                h_flex()
                    .w(px(320.))
                    .gap(px(ds::space::XS))
                    .child(ds::icon_button(format!("{prefix}-add"), ui::IconName::Plus))
                    .child(
                        strip
                            .debug_selector(move || format!("{prefix}-strip"))
                            .flex_1()
                            .gap(px(ds::space::XS))
                            .children(pills(prefix)),
                    )
            };
            v_flex()
                .items_start()
                .gap(px(ds::space::LG))
                .child(row(ds::control_strip(), "kept"))
                .child(row(h_flex().min_w_0().overflow_hidden(), "cut"))
        }
    }

    #[gpui::test]
    fn a_control_strip_never_cuts_its_controls_outlines(cx: &mut TestAppContext) {
        cx.update(studio_theme::init_test);
        let (_, cx): (_, &mut VisualTestContext) = cx.add_window_view(|_, _| StripProbe);
        cx.run_until_parked();
        let ring = gpui::px(ds::elevation::RING);
        let outline_shown = |cx: &mut VisualTestContext, [strip, pills @ ..]: [&'static str; 3]| {
            let strip = cx.debug_bounds(strip).expect("the strip is drawn");
            pills.iter().all(|pill| {
                let pill = cx.debug_bounds(pill).expect("the pill is drawn");
                // The strip's box is its clip.
                pill.left() - ring >= strip.left()
                    && pill.top() - ring >= strip.top()
                    && pill.right() + ring <= strip.right()
                    && pill.bottom() + ring <= strip.bottom()
            })
        };
        assert!(
            outline_shown(cx, ["kept-strip", "kept-model", "kept-access"]),
            "a control strip keeps its pills' outlines inside its clip"
        );
        assert!(
            !outline_shown(cx, ["cut-strip", "cut-model", "cut-access"]),
            "a plain clipping row cuts them, which this test exists to catch"
        );
        let strip = cx.debug_bounds("kept-strip").unwrap();
        assert_eq!(
            f32::from(strip.size.height),
            ds::size::BAR_BUTTON + 2. * ds::elevation::RING,
            "a strip is its controls' height with their outlines"
        );
    }
}
