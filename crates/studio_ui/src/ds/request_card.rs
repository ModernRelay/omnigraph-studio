//! A request that waits on the person (an agent asking to run a command or change a file): a
//! [`card`](super::card) that says in its title what will happen, keeps everything else about
//! the request behind one Details disclosure, and has its answers at its foot.
//!
//! The title wraps to two lines at most and then ends in an ellipsis; when it is cut, its whole
//! text is the title's tooltip. The details are closed until the person opens them: each part
//! of the stack that has something to say about a request adds it there ([`RequestCard::detail_row`],
//! [`RequestCard::detail_text`], [`RequestCard::detail`]), in the order added, and the card
//! draws one disclosure for all of them.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, ElementId, EmptyView, Pixels, SharedString, StyledText, Window, canvas,
};
use ui::prelude::*;

use super::{Anchor, TipContent, Tipped as _, card, icon, size, space, text, tooltip};

/// How many lines a request's title takes before it ends in an ellipsis.
pub const TITLE_LINES: usize = 2;

/// One part of a request's details.
enum Detail {
    /// A sentence, muted.
    Text(SharedString),
    /// A label and its value in the code font ("Runs in" and a folder).
    Row(SharedString, SharedString),
    /// Anything else, drawn as given (a command's lines, a diff).
    Element(AnyElement),
}

/// What the Details disclosure does when it is pressed.
type Toggle = Box<dyn Fn(&mut Window, &mut App)>;

/// A request that waits on the person. Made by [`request_card`].
#[derive(IntoElement)]
pub struct RequestCard {
    id: ElementId,
    icon: IconName,
    tone: Color,
    title: SharedString,
    details: Vec<Detail>,
    open: bool,
    toggle: Option<Toggle>,
    details_max_h: Option<Pixels>,
    on_details_bounds: Option<Box<dyn Fn(Bounds<Pixels>)>>,
    actions: Option<AnyElement>,
    details_tip: Option<TipContent>,
    clear: Option<Anchor>,
}

/// A request card named `id` (every control in it is named under it), led by `icon` in
/// `tone`, whose title says what will happen in a few words ("Edit cards.rs").
pub fn request_card(
    id: impl Into<ElementId>,
    icon: IconName,
    tone: Color,
    title: impl Into<SharedString>,
) -> RequestCard {
    RequestCard {
        id: id.into(),
        icon,
        tone,
        title: title.into(),
        details: Vec::new(),
        open: false,
        toggle: None,
        details_max_h: None,
        on_details_bounds: None,
        actions: None,
        details_tip: None,
        clear: None,
    }
}

impl RequestCard {
    /// A labelled row of the details: `value` in the code font, wrapping.
    pub fn detail_row(
        mut self,
        label: impl Into<SharedString>,
        value: impl Into<SharedString>,
    ) -> Self {
        self.details.push(Detail::Row(label.into(), value.into()));
        self
    }

    /// A sentence in the details.
    pub fn detail_text(mut self, text: impl Into<SharedString>) -> Self {
        self.details.push(Detail::Text(text.into()));
        self
    }

    /// Anything else in the details, drawn as given.
    pub fn detail(mut self, element: impl IntoElement) -> Self {
        self.details
            .push(Detail::Element(element.into_any_element()));
        self
    }

    /// Whether the details are open, and what pressing Details does. The view keeps the state:
    /// closed unless it says otherwise.
    pub fn details_open(
        mut self,
        open: bool,
        toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.open = open;
        self.toggle = Some(Box::new(toggle));
        self
    }

    /// The Details disclosure's tooltip: its key, where it has one. It never covers the card.
    pub fn details_tip(mut self, tip: TipContent) -> Self {
        self.details_tip = Some(tip);
        self
    }

    /// Hangs the card's own tooltips (its title's, its Details') clear of `region`, the
    /// surface the card is part of (a panel's foot, with the composer under the card), rather
    /// than of the card alone.
    pub fn tips_clear_of(mut self, region: &Anchor) -> Self {
        self.clear = Some(region.clone());
        self
    }

    /// The tallest the open details grow before they scroll.
    pub fn details_max_h(mut self, height: Pixels) -> Self {
        self.details_max_h = Some(height);
        self
    }

    /// Told where the details are laid out each frame (nothing tall while they are closed).
    pub fn on_details_bounds(mut self, measured: impl Fn(Bounds<Pixels>) + 'static) -> Self {
        self.on_details_bounds = Some(Box::new(measured));
        self
    }

    /// The answers, at the card's foot on the right.
    pub fn actions(mut self, actions: impl IntoElement) -> Self {
        self.actions = Some(actions.into_any_element());
        self
    }
}

/// The one Details disclosure Studio draws (a request card's, the agent panel's empty state's):
/// a chevron and the word, muted until pointed at, named `id` and as its debug selector. Its
/// owner keeps whether it is `open` and says what a press does.
pub fn details_toggle(id: &'static str, open: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let muted = Color::Muted.color(cx);
    let strong = Color::Default.color(cx);
    h_flex()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label("Details")
        .aria_expanded(open)
        .px(px(space::XS))
        .gap(px(space::XS))
        .rounded(px(super::radii(cx).xs))
        .text_color(muted)
        .cursor_pointer()
        .hover(move |style| style.text_color(strong))
        .child(icon::chevron(if open { 1. } else { 0. }, muted))
        .child(
            div()
                .text_size(text::meta_size(cx))
                .child(SharedString::from("Details")),
        )
}

impl RenderOnce for RequestCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let card_region = Anchor::new();
        // What its tooltips keep clear of: the card, or what it is part of.
        let region = self.clear.clone().unwrap_or_else(|| card_region.clone());
        let code = studio_theme::agent::code_font(cx);

        // The title: two lines, then an ellipsis; the whole of it on hover once it is cut.
        let styled = StyledText::new(self.title.clone());
        let layout = styled.layout().clone();
        let clipped = Rc::new(Cell::new(false));
        let title = {
            let (clipped, full) = (clipped.clone(), self.title.clone());
            let (tip_clipped, tip_full, tip_region) =
                (clipped.clone(), self.title.clone(), region.clone());
            div()
                .id("request-card-title")
                .debug_selector(|| "request-card-title".into())
                .flex_1()
                .min_w_0()
                .text_size(text::body_size(cx))
                .line_clamp(TITLE_LINES)
                .text_ellipsis()
                .child(styled)
                .child(
                    canvas(
                        move |_, _, _| clipped.set(layout.text() != full.as_ref()),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_0(),
                )
                .tip_fn(move |_, cx| {
                    if tip_clipped.get() {
                        tooltip(tip_full.clone())
                            .clear_of(&tip_region)
                            .into_view(cx)
                    } else {
                        cx.new(|_| EmptyView).into()
                    }
                })
        };
        let header = h_flex()
            .w_full()
            .items_start()
            .gap(px(space::MD))
            .px(px(space::LG))
            .pt(px(space::MD))
            .child(
                div()
                    .flex_none()
                    .pt(px(space::XXS))
                    .child(icon::lead(self.icon).color(self.tone)),
            )
            .child(title);

        let has_details = !self.details.is_empty();
        // Under the title, where its text starts.
        let inset = space::LG + size::ROW_ICON + space::MD;
        let disclosure = has_details.then(|| {
            details_toggle("request-card-details-toggle", self.open, cx)
                .ml(px(inset - space::XS))
                .when_some(self.toggle, |row, toggle| {
                    row.on_click(move |_, window, cx| toggle(window, cx))
                })
                .when_some(self.details_tip, |row, tip| {
                    row.tip(tip.or_clear_of(&region))
                })
        });
        let details = (has_details && self.open).then(|| {
            let parts = self.details.into_iter().map(|part| match part {
                Detail::Text(said) => div().child(text::meta(said)).into_any_element(),
                Detail::Row(label, value) => h_flex()
                    .items_start()
                    .gap(px(space::SM))
                    .child(div().flex_none().child(text::meta(label)))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font_family(code.clone())
                            .text_size(text::meta_size(cx))
                            .child(value),
                    )
                    .into_any_element(),
                Detail::Element(element) => element,
            });
            v_flex()
                .id("request-card-details")
                .debug_selector(|| "request-card-details".into())
                .when_some(self.details_max_h, |body, height| body.max_h(height))
                .overflow_y_scroll()
                .pl(px(inset))
                .pr(px(space::LG))
                .pt(px(space::SM))
                .gap(px(space::XS))
                .children(parts)
        });
        let measured = self.on_details_bounds.map(|measured| {
            canvas(move |bounds, _, _| measured(bounds), |_, _, _, _| {})
                .absolute()
                .size_full()
        });

        card(cx)
            .id(self.id)
            .debug_selector(|| "request-card".into())
            .relative()
            .child(card_region.element())
            .child(header)
            .when_some(disclosure, |card, disclosure| {
                card.child(div().pt(px(space::XS)).child(disclosure))
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .children(details)
                    .children(measured),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(space::XS))
                    .px(px(space::MD))
                    .pt(px(space::MD))
                    .pb(px(space::MD))
                    .children(self.actions),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    struct Host {
        title: SharedString,
        open: bool,
        details: bool,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
            let card = request_card("card", IconName::Lock, Color::Warning, self.title.clone())
                .actions(div().child("Allow"));
            // Closed unless the view says otherwise.
            let card = if self.open {
                card.details_open(true, |_, _| {})
            } else {
                card
            };
            let card = if self.details {
                card.detail_row("Runs in", "/demo").detail(
                    div()
                        .debug_selector(|| "the-command".into())
                        .child("ls -la"),
                )
            } else {
                card
            };
            div()
                .pt(px(300.))
                .pl(px(40.))
                .child(div().w(px(240.)).child(card))
        }
    }

    fn host(cx: &mut TestAppContext) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(studio_theme::init_test);
        let (host, cx) = cx.add_window_view(|_, _| Host {
            title: "Edit cards.rs".into(),
            open: false,
            details: true,
        });
        cx.run_until_parked();
        (host, cx)
    }

    fn set(host: &Entity<Host>, change: impl FnOnce(&mut Host), cx: &mut VisualTestContext) {
        host.update(cx, |host, cx| {
            change(host);
            cx.notify();
        });
        // Away from the title, so no tooltip stays open.
        cx.simulate_mouse_move(gpui::point(px(1.), px(1.)), None, Modifiers::none());
        cx.run_until_parked();
    }

    fn title_height(cx: &mut VisualTestContext) -> Pixels {
        cx.debug_bounds("request-card-title")
            .expect("the title is drawn")
            .size
            .height
    }

    /// Hovers the title until a tooltip would show: where the tooltip's title is drawn, if
    /// one is.
    fn title_tooltip(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
        let title = cx.debug_bounds("request-card-title").expect("the title");
        cx.simulate_mouse_move(title.center(), None, Modifiers::none());
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.debug_bounds("tooltip-title")
    }

    const LONG: &str = "Show the Project type in the table, then open each of its rows and \
                        read the name of every person who contributes to it, one by one";

    /// A title that fits is one line and has no tooltip; one that does not wraps to two lines
    /// and stops there, however long, and hovering it shows the whole of it, clear of the card.
    #[gpui::test]
    fn a_title_wraps_to_two_lines_then_ends_with_its_whole_text_on_hover(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        let line = title_height(cx);
        assert!(line > px(0.));
        assert!(
            title_tooltip(cx).is_none(),
            "a title shown whole has no tooltip"
        );

        set(
            &host,
            |host| host.title = "Show the Project type in the table".into(),
            cx,
        );
        assert_eq!(
            title_height(cx),
            line * 2.,
            "a longer title wraps to a second line"
        );

        set(&host, |host| host.title = LONG.into(), cx);
        assert_eq!(
            title_height(cx),
            line * TITLE_LINES as f32,
            "a long title stops at two lines"
        );
        let card = cx.debug_bounds("request-card").expect("the card");
        let tip = title_tooltip(cx).expect("a cut title shows its whole text on hover");
        assert!(
            !tip.intersects(&card),
            "the tooltip is clear of the card: {tip:?}, {card:?}"
        );
    }

    /// The details are closed until opened, and hold what was added to them; a card with none
    /// has no disclosure.
    #[gpui::test]
    fn the_details_are_closed_until_opened(cx: &mut TestAppContext) {
        let (host, cx) = host(cx);
        assert!(cx.debug_bounds("request-card-details-toggle").is_some());
        assert!(cx.debug_bounds("request-card-details").is_none());
        assert!(cx.debug_bounds("the-command").is_none());

        set(&host, |host| host.open = true, cx);
        assert!(cx.debug_bounds("request-card-details").is_some());
        assert!(
            cx.debug_bounds("the-command").is_some(),
            "it holds the command"
        );

        set(&host, |host| host.details = false, cx);
        assert!(cx.debug_bounds("request-card-details-toggle").is_none());
    }
}
