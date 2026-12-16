//! The design system gallery (spec 002, "Visual language"): every token and component of
//! `studio_ui::ds` in the current window style. Design changes are rendered here first, flat
//! and glass, before they reach a surface.

use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, Hsla, Render, SharedString, Window,
};
use studio_ui::ds::Tipped;
use studio_ui::ds::{
    self, ActivityRow, Dotted as _, SidebarRow, radii, size, space, surface, text,
};
use studio_workspace::{Item, ItemEvent, SavedItem};
use ui::Severity;
use ui::prelude::*;

pub struct DesignGallery {
    focus_handle: FocusHandle,
}

impl DesignGallery {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
        }
    }
}

impl EventEmitter<ItemEvent> for DesignGallery {}

impl Focusable for DesignGallery {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for DesignGallery {
    /// The gallery reads nothing from a graph's server.
    fn reads_graph(&self) -> bool {
        false
    }

    fn tab_title(&self, _cx: &App) -> SharedString {
        "Design system".into()
    }

    fn tab_icon(&self, _cx: &App) -> Option<IconName> {
        Some(IconName::Sparkle)
    }

    fn dedupe_key(&self, _cx: &App) -> Option<SharedString> {
        Some("design-system".into())
    }

    fn serialize(&self, _cx: &App) -> Option<SavedItem> {
        Some(SavedItem {
            kind: "design-system".into(),
            data: serde_json::Value::Null,
        })
    }
}

/// A gallery section: a quiet heading, then its specimens.
fn section(title: &'static str, body: impl IntoElement) -> Div {
    v_flex()
        .gap(px(space::LG))
        .child(text::meta(title))
        .child(body)
}

impl Render for DesignGallery {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = ds::is_glass(cx);
        let focus = self.focus_handle.clone();

        let scale = h_flex().gap(px(space::XL)).items_end().children(
            [
                ("XS", space::XS),
                ("SM", space::SM),
                ("MD", space::MD),
                ("LG", space::LG),
                ("XL", space::XL),
                ("XXL", space::XXL),
                ("XXXL", space::XXXL),
            ]
            .into_iter()
            .map(|(name, value)| {
                v_flex()
                    .gap(px(space::XS))
                    .items_center()
                    .child(
                        div()
                            .size(px(value))
                            .rounded(px(radii(cx).xs))
                            // ds-exempt: a specimen of a spacing step, not interface
                            .bg(surface::accent(cx).opacity(0.35)),
                    )
                    .child(text::meta(format!("{name} {value}")))
            }),
        );
        let corners = h_flex().gap(px(space::XL)).children(
            [
                ("XS", radii(cx).xs),
                ("SM", radii(cx).sm),
                ("MD", radii(cx).md),
                ("LG", radii(cx).lg),
                ("MODAL", radii(cx).modal),
            ]
            .into_iter()
            .map(|(name, value)| {
                v_flex()
                    .gap(px(space::XS))
                    .items_center()
                    .child(
                        div()
                            .size(px(size::STRIP))
                            .rounded(px(value))
                            .border_1()
                            .border_color(surface::control_border(cx))
                            .bg(surface::document(cx)),
                    )
                    .child(text::meta(format!("{name} {value}")))
            }),
        );
        let swatch = |name: &'static str, fill: Hsla, shadow: bool| {
            v_flex()
                .gap(px(space::XS))
                .items_center()
                .child(
                    div()
                        .size(px(2. * size::CONTROL))
                        .rounded(px(radii(cx).md))
                        .bg(fill)
                        .border_1()
                        .border_color(surface::rule(cx))
                        .when(shadow, |d| d.shadow(ds::elevation::raised(cx))),
                )
                .child(text::meta(name))
        };
        let surfaces = h_flex()
            .gap(px(space::XL))
            .child(swatch("chrome", surface::chrome(cx), false))
            .child(swatch("document", surface::document(cx), false))
            .child(swatch("sunken", surface::sunken(cx), false))
            .child(swatch("hover", surface::hover(cx), false))
            .child(swatch(
                "selected · chrome",
                surface::selected_chrome(cx),
                false,
            ))
            .child(swatch("well", surface::well(cx), false))
            .child(swatch(
                "selected · document",
                surface::selected_document(cx),
                false,
            ))
            .child(swatch("rule", surface::rule(cx), false));
        let texts = v_flex()
            .gap(px(space::SM))
            .child(text::title("Title · Radia Knuth"))
            .child(text::body("Body · Chief Scientist at Allen Labs"))
            .child(text::muted("Muted · String? · 200 rows"))
            .child(text::meta("Meta · 2 h ago"))
            .child(text::code("Code · hb1.01M4R…EP12CTBE", cx));

        // The left dock: a header strip of icon tabs, the active panel, then the connection.
        let strip = |height: f32| {
            h_flex()
                .h(px(height))
                .flex_none()
                .px(px(space::SM))
                .gap(px(space::XXS))
                .items_center()
        };
        let sidebar = v_flex()
            .w(px(size::SIDEBAR_WIDTH))
            .rounded(px(radii(cx).lg))
            .relative()
            .overflow_hidden()
            .map(|d| {
                if glass {
                    d.bg(surface::page(cx)).child(ds::wash())
                } else {
                    d.bg(surface::chrome(cx))
                        .border_1()
                        .border_color(surface::rule(cx))
                }
            })
            .child(
                strip(size::HEADER_STRIP)
                    .border_b_1()
                    .border_color(surface::rule(cx))
                    .children(
                        [
                            (IconName::Table, "Types"),
                            (IconName::ListTree, "Explore"),
                            (IconName::GitBranch, "Branches"),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (icon, title))| {
                            studio_ui::ds::icon_button(("g-dock-tab", index), icon)
                                .toggle_state(index == 0)
                                .tip(studio_ui::ds::tooltip(title))
                        }),
                    ),
            )
            .child(
                v_flex()
                    .pb(px(space::LG))
                    .child(ds::section_label("Types"))
                    .child(
                        SidebarRow::new("g-company", "Company")
                            .start(studio_ui::type_swatch("Company", &demo_tints(), cx))
                            .end(ds::sidebar_count("25")),
                    )
                    .child(
                        SidebarRow::new("g-person", "Person")
                            .start(studio_ui::type_swatch("Person", &demo_tints(), cx))
                            .end(ds::sidebar_count("200"))
                            .selected(true),
                    )
                    .child(
                        SidebarRow::new("g-knows", "Knows")
                            .start(studio_ui::kind_swatch("Knows", true, &demo_tints(), cx))
                            .end(ds::sidebar_count("412"))
                            .muted(true),
                    )
                    // A row's button shows in its trailing value's place under the pointer.
                    .child(
                        SidebarRow::new("g-branch", "feature/rows")
                            .icon(IconName::GitBranch)
                            .end(ds::sidebar_count("1 h ago"))
                            .actions(ds::row_action_button("g-switch", "Switch")),
                    )
                    .child(ds::sidebar_placeholder(
                        "g-explore",
                        IconName::ListTree,
                        "No node",
                        "An empty panel: one dim row, how to fill it in a tooltip",
                    )),
            )
            .child(
                strip(size::STRIP)
                    .px(px(space::MD))
                    .gap(px(space::SM))
                    .border_t_1()
                    .border_color(surface::rule(cx))
                    .child(studio_ui::ds::dot(Color::Success))
                    .child(text::body("environment"))
                    .child(text::muted("Ready"))
                    .child(div().flex_1())
                    .child(studio_ui::ds::icon::meta(IconName::ChevronUpDown)),
            );
        let columns = [
            (IconName::CaseSensitive, "slug", "String · key"),
            (IconName::CaseSensitive, "name", "String"),
            (IconName::CaseSensitive, "title", "String?"),
        ];
        let rows = [
            ("person-000000", "Radia Knuth", "Chief Scientist"),
            ("person-000001", "Donald Dijkstra", "Researcher"),
            ("person-000002", "Grace Allen", "—"),
        ];
        // A grid card; the type table draws the same cells
        // with no card, flush in its document under its toolbar: header cells of the kind's
        // icon and a muted name (the first ordering the rows, in ink, its menu shown as under
        // the pointer), then data cells, every cell's rule on its right but the last's; the
        // selected row on its fill and its Peek shown.
        let last = columns.len() - 1;
        let ruled = |cell: Div, at: usize| {
            let cell = cell.flex_1().min_w_0();
            if at < last {
                ds::cell_rule(cell, cx)
            } else {
                cell
            }
        };
        let table = ds::card(cx)
            .child(ds::card_title(
                ds::icon_tile(IconName::Table, cx),
                "3 rows",
                Some("main".into()),
            ))
            .child(
                ds::header_row(cx).children(columns.iter().enumerate().map(
                    |(at, (icon, name, detail))| {
                        ruled(
                            ds::header_cell(Some(*icon), *name, at == 0)
                                .child(text::meta(*detail).color(Color::Disabled))
                                .when(at == 0, |cell| {
                                    cell.child(div().flex_1()).child(ds::row_icon_button(
                                        "g-column-menu",
                                        IconName::Ellipsis,
                                    ))
                                }),
                            at,
                        )
                    },
                )),
            )
            .children(rows.iter().enumerate().map(|(index, values)| {
                let values = [values.0, values.1, values.2];
                ds::grid_row(cx)
                    .when(index == 0, |row| row.bg(surface::selected_document(cx)))
                    .children(values.iter().enumerate().map(|(at, value)| {
                        ruled(
                            ds::data_cell().child(text::body(*value)).when(
                                index == 0 && at == 0,
                                |cell| {
                                    cell.child(div().flex_1())
                                        .child(ds::row_icon_button("g-peek", IconName::Eye))
                                },
                            ),
                            at,
                        )
                    }))
            }));

        // The command palette's parts: a tray of inset panels, a group's label above its own,
        // rows led by neutral tiles (a type's colour as its dot) with their keys as caps, the
        // highlighted row, and the footer's raised key hints.
        let palette_row = |id: &'static str, tile: Div, label: &'static str, end: AnyElement| {
            ds::MenuRow::new(id)
                .height(size::PALETTE_ROW)
                .radius(radii(cx).inset_row())
                .inset((size::PALETTE_ROW - size::ICON_TILE) / 2.)
                .start_slot(tile)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .child(text::plain(label))
                        .child(end),
                )
        };
        let palette = v_flex()
            .w(px(size::MODAL_WIDTH))
            .p(px(space::XS))
            .gap(px(space::XS))
            .rounded(px(radii(cx).modal))
            .bg(surface::tray(cx))
            .border_1()
            .border_color(surface::floating_border(cx))
            .child(
                ds::inset_panel(cx).child(
                    h_flex()
                        .h(px(size::CONTROL))
                        .px(px(space::SM))
                        .gap(px(space::MD))
                        .child(ds::icon::lead(IconName::MagnifyingGlass))
                        .child(text::muted(
                            "Search commands, types, nodes, queries and branches…",
                        )),
                ),
            )
            .child(
                ds::segmented(cx)
                    .child(ds::segment("g-tab-all", "All", true, cx))
                    .child(ds::segment("g-tab-types", "Types", false, cx))
                    .child(ds::segment("g-tab-commands", "Commands", false, cx)),
            )
            .child(ds::inset_label("Recent", size::PALETTE_ROW))
            .child(
                ds::inset_panel(cx).child(
                    palette_row(
                        "g-palette-person",
                        ds::tile(cx).child(ds::type_dot("Person", &demo_tints())),
                        "Person",
                        text::muted("node · 200 rows").into_any_element(),
                    )
                    .toggle_state(true),
                ),
            )
            .child(
                h_flex()
                    .px(px(space::SM))
                    .py(px(space::SM))
                    .child(
                        div()
                            .flex_1()
                            .child(text::meta("Open this node type's table.")),
                    )
                    .child(
                        ds::key_hints()
                            .child(
                                ds::key_hint(&menu::SelectPrevious, "Navigate", &focus, cx)
                                    .and(&menu::SelectNext, &focus)
                                    .raised(),
                            )
                            .child(ds::key_hint(&menu::Confirm, "Select", &focus, cx).raised())
                            .child(ds::key_hint(&menu::Cancel, "Close", &focus, cx).raised()),
                    ),
            );

        // An object's properties, as an inspector shows a node, after the reference meeting
        // card's body: rows of boxed values, a list with its "+", a relationship's neighbours,
        // then a long text under a fold.
        let label = size::FIELD_LABEL;
        let properties = ds::card(cx).child(
            ds::card_body()
                .gap(px(space::XS))
                .child(
                    ds::property_row(IconName::CaseSensitive, "name", label)
                        .child(ds::property_value().child(ds::value_text("Donald Dijkstra", cx))),
                )
                .child(
                    ds::property_row(IconName::CaseSensitive, "email", label).child(
                        ds::property_value()
                            .child(ds::value_text("donald.dijkstra1@research.example.com", cx)),
                    ),
                )
                .child(
                    ds::property_row(IconName::Clock, "born", label)
                        .child(ds::property_value().child(ds::value_text("1985-01-11", cx))),
                )
                .child(
                    ds::property_row(IconName::ListTodo, "status", label).child(
                        ds::property_value().child(ds::value_select("g-status", "confirmed")),
                    ),
                )
                .child(ds::property_row(IconName::Check, "active", label).child(
                    ds::property_value().child(ds::switch("g-active", ToggleState::Selected, cx)),
                ))
                .child(
                    ds::property_row(IconName::CaseSensitive, "tags", label).child(
                        ds::property_value().child(
                            ds::value_list()
                                .child(ds::value_text("databases", cx))
                                .child(ds::value_text("security", cx))
                                .child(ds::value_text("graphs", cx)),
                        ),
                    ),
                )
                .child(div().py(px(space::MD)).flex().child(ds::rule_h(cx)))
                // A relationship's neighbours are rows under its fold, not values: each is a
                // node to go to. The × shows under the pointer.
                .child(
                    v_flex()
                        .mx(px(-space::XS))
                        .child(
                            ds::fold_row("g-knows", "knows → Person", true, cx)
                                .child(text::meta("4")),
                        )
                        .children(
                            [
                                "Shafi Wirth",
                                "Barbara Dahl",
                                "Yukihiro Knuth",
                                "Frances Lamarr",
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(n, name)| {
                                ds::SidebarRow::new(("g-knows", n), name)
                                    .flush()
                                    .start(studio_ui::type_mark("Person", name, &demo_tints(), cx))
                                    .actions(ds::value_remove(("g-remove", n)))
                            }),
                        )
                        .child(
                            ds::fold_row("g-works", "worksAt → Company", false, cx)
                                .child(text::meta("1")),
                        ),
                )
                .child(
                    div()
                        .pt(px(space::MD))
                        .child(ds::fold("g-fold", "about", true)),
                )
                .child(text::body(
                    "Works on storage engines and query planning; reviews the graph's \
                     schema changes and keeps its release notes.",
                )),
        );

        // A toolbar's controls as chips: unset, its button alone; set, what it is set to and
        // a clear button. An applied filter's pill beside them is the same family.
        let chips = h_flex()
            .gap(px(space::SM))
            .items_center()
            .flex_wrap()
            .child(ds::control_chip(
                "g-views",
                ds::chip_button("g-views-button", IconName::Star, "Views", None),
            ))
            .child(
                ds::control_chip(
                    "g-columns",
                    ds::chip_button(
                        "g-columns-button",
                        IconName::Eye,
                        "Columns",
                        Some("3 hidden".into()),
                    ),
                )
                .on_clear("Show every column", |_, _, _| {}),
            )
            .child(
                ds::control_chip(
                    "g-sort",
                    ds::chip_button(
                        "g-sort-button",
                        IconName::ArrowDown,
                        "Sort",
                        Some("name".into()),
                    ),
                )
                .on_clear("Clear the sort", |_, _, _| {}),
            )
            .child(
                ds::control_chip(
                    "g-filters",
                    ds::chip_button(
                        "g-filters-button",
                        IconName::Filter,
                        "Filters",
                        Some("2".into()),
                    ),
                )
                .on_clear("Clear the filters", |_, _, _| {}),
            )
            .child(ds::control_chip(
                "g-row",
                ds::chip_button("g-row-button", IconName::Plus, "Row", None),
            ))
            .child(ds::filter_pill(
                "g-filter",
                IconName::CaseSensitive,
                "title",
                "is",
                Some("Founder".into()),
                |_, _, _| {},
                cx,
            ));

        let feed_rows = vec![
            ActivityRow::new(
                "f1",
                IconName::Person,
                "act-dev",
                "failed to change",
                "3m ago",
            )
            .status(ds::Status::Failed)
            .object("person-000014")
            .place("on", IconName::GitBranch, "ops/retitle"),
            ActivityRow::new("f2", IconName::Person, "act-dev", "is proposing", "31m ago")
                .status(ds::Status::Running)
                .object("Retitle person-000000"),
            ActivityRow::new("f3", IconName::Person, "act-dev", "committed", "1h ago")
                .object("Retitle person-000000")
                .place("to", IconName::GitBranch, "ops/retitle"),
            ActivityRow::new("f4", IconName::Person, "act-dev", "created", "2h ago")
                .object("ops/retitle")
                .place("from", IconName::GitBranch, "main"),
            ActivityRow::new("f5", IconName::Person, "act-dev", "merged", "3h ago")
                .object("review")
                .place("into", IconName::GitBranch, "main"),
        ];
        let feed = if glass { ds::sheet(cx) } else { ds::card(cx) }.children(feed_rows);

        let empty = div()
            .h(px(size::PREVIEW_MAX_HEIGHT))
            .rounded(px(radii(cx).md))
            .border_1()
            .border_color(surface::rule(cx))
            .child(
                ds::empty_state(IconName::Sparkle, "No tab open").child(
                    div().w(px(size::STATE_ACTIONS)).child(
                        studio_ui::ds::button("g-search", "Search")
                            .full_width()
                            .style(ButtonStyle::Outlined)
                            .start_icon(Icon::new(IconName::MagnifyingGlass)),
                    ),
                ),
            );

        // What a view shows instead of its content: reading it, and failing to.
        let state_frame = || {
            div()
                .h(px(size::PREVIEW_MAX_HEIGHT))
                .rounded(px(radii(cx).md))
                .border_1()
                .border_color(surface::rule(cx))
        };
        let states = h_flex()
            .gap(px(space::LG))
            .child(
                state_frame()
                    .w(px(size::STATE_DETAIL_WIDTH))
                    .child(ds::loading_state("Reading Person…")),
            )
            .child(
                state_frame().w(px(size::STATE_DETAIL_WIDTH)).child(
                    ds::error_state(
                        "Person could not be read",
                        "Could not reach the server: the connection was refused",
                    )
                    .child(ds::button("g-retry", "Refresh").style(ButtonStyle::Outlined)),
                ),
            );

        let settings_rows = ds::card(cx)
            .px(px(space::XL))
            .child(
                ds::setting_row(
                    "g-setting-style",
                    "Window style",
                    "Columns on solid panels, or the document as a sheet over a faint wash.",
                    ds::segmented(cx)
                        .child(ds::segment("g-flat", "Flat", true, cx))
                        .child(ds::segment("g-glass", "Glass", false, cx)),
                    None,
                )
                .border_b_1()
                .dotted(cx),
            )
            .child(ds::setting_row(
                "g-setting-size",
                "Table page size",
                "Rows read per page in type tables.",
                text::body("100"),
                Some(Box::new(
                    |_: &gpui::ClickEvent, _: &mut Window, _: &mut App| {},
                )),
            ));

        // Buttons, after Tower's (spec 002, "Buttons"): every variant at a control's height,
        // each size by its role (a control, a toolbar, a row, a tab), icon buttons, and the
        // toggled and disabled states.
        let variants = [
            ("Primary", ds::Variant::Primary),
            ("Secondary", ds::Variant::Secondary),
            ("Outline", ds::Variant::Outline),
            ("Ghost", ds::Variant::Ghost),
            ("Destructive", ds::Variant::Destructive),
            ("Glass", ds::Variant::Glass),
        ];
        let buttons = v_flex()
            .gap(px(space::LG))
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .children(
                        variants
                            .into_iter()
                            .enumerate()
                            .map(|(index, (label, variant))| {
                                ds::Button::new(("g-variant", index), label).variant(variant)
                            }),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .items_center()
                    .child(ds::button("g-size-pill", "Pill").variant(ds::Variant::Outline))
                    .child(
                        ds::bar_button("g-size-rounded", "Rounded").variant(ds::Variant::Outline),
                    )
                    .child(ds::row_button("g-size-row", "Row").variant(ds::Variant::Outline))
                    .child(
                        ds::icon_button("g-icon-button", IconName::Plus)
                            .variant(ds::Variant::Outline),
                    )
                    .child(
                        ds::row_icon_button("g-icon-row", IconName::Plus)
                            .variant(ds::Variant::Outline),
                    )
                    .child(
                        ds::inline_icon_button("g-icon-inline", IconName::Plus)
                            .variant(ds::Variant::Outline),
                    ),
            )
            .child(
                h_flex()
                    .gap(px(space::MD))
                    .items_center()
                    .child(ds::Button::new("g-toggled", "Toggled").toggle_state(true))
                    .child(
                        ds::Button::new("g-disabled", "Disabled")
                            .variant(ds::Variant::Primary)
                            .disabled(true),
                    )
                    .child(
                        ds::Button::new("g-icon-label", "Row")
                            .start_icon(Icon::new(IconName::Plus)),
                    )
                    .child(ds::icon_button("g-icon-ghost", IconName::Ellipsis))
                    .child(ds::icon_button("g-icon-toggled", IconName::Filter).toggle_state(true)),
            );

        // A modal's card (spec 002, "Modals"): header, body and footer.
        let modal = ds::modal(cx)
            .child(
                ds::ModalHeader::new("Delete Acme")
                    .description(SharedString::from(
                        "Removes it and its relationships from main. Also deletes 1 Person that \
                         cannot exist without it. You can undo this right after.",
                    ))
                    .meta(ds::write_target("main", cx))
                    .on_close(|_, _, _| {}),
            )
            .child(
                ds::modal_body().child(
                    ds::row_list(cx).child(
                        h_flex()
                            .h(px(size::SIDEBAR_ROW))
                            .px(px(space::MD))
                            .gap(px(space::MD))
                            .child(studio_ui::type_swatch("Person", &demo_tints(), cx))
                            .child(studio_ui::ds::text::body("Ada Lovelace"))
                            .child(div().flex_1())
                            .child(studio_ui::ds::text::meta("needs WorksAt")),
                    ),
                ),
            )
            .child(
                ds::modal_footer(cx)
                    .child(ds::cancel_button("g-modal-cancel"))
                    .child(
                        ds::action_button("g-modal-delete", "Delete")
                            .variant(ds::Variant::Destructive)
                            .key_binding(ui::KeyBinding::for_action_in(&menu::Confirm, &focus, cx)),
                    ),
            );

        // A context menu (spec 002, "Menus"): a group header, rows, the highlighted row, a
        // checked one, a disabled one, and a separator.
        let menu = ds::menu_surface(v_flex().w(px(size::STATE_ACTIONS)).p(px(space::XS)), cx)
            .child(ds::menu_header("Row".into()))
            .child(
                ds::MenuRow::new("g-menu-open")
                    .toggle_state(true)
                    .child(text::plain("Open page")),
            )
            .child(ds::MenuRow::new("g-menu-edit").child(text::plain("Edit cell")))
            .child(
                ds::MenuRow::new("g-menu-wrap")
                    .start_slot(studio_ui::ds::icon::lead(IconName::Check).color(Color::Accent))
                    .child(text::plain("Wrap long text")),
            )
            .child(
                ds::MenuRow::new("g-menu-disabled")
                    .disabled(true)
                    .child(text::plain("Paste").color(Color::Disabled)),
            )
            .child(ds::menu_separator(cx))
            .child(ds::MenuRow::new("g-menu-delete").child(text::plain("Delete row")));

        // A graph that cannot be read: spec 053's credential pages, from the one value the
        // window draws them from.
        let pages = {
            use studio_workspace::open_failure::{Holder, OpenFailure, Place, page, specimen};
            let cloud = Place::Cluster {
                plane: "Omnigraph Cloud".into(),
                route: "https://platform.omnigraph.dev".into(),
                organization: "until-labs".into(),
                organization_id: "org_01".into(),
                cluster: "01M5MD5TK0BBQHX7FPTXD8RQX7".into(),
            };
            let server = Place::Server {
                host: "127.0.0.1:8443".into(),
                url: "http://127.0.0.1:8443".into(),
            };
            let cell = |failure: OpenFailure, place: &Place| {
                div()
                    .debug_selector(|| "graph-page-specimen".into())
                    .w(px(size::STATE_DETAIL_WIDTH + 2. * space::XL))
                    .p(px(space::XL))
                    .rounded(px(radii(cx).md))
                    .border_1()
                    .border_color(surface::rule(cx))
                    .child(specimen(&page(&failure, "gtm", place), cx))
            };
            let row = || h_flex().gap(px(space::XL)).items_start();
            v_flex()
                .gap(px(space::XL))
                .child(
                    row()
                        .child(cell(OpenFailure::PlaneSignedOut, &cloud))
                        .child(cell(
                            OpenFailure::NoAccess {
                                holder: Holder::Person {
                                    name: Some("ada@example.com".into()),
                                },
                                principal: None,
                                readable: vec!["strategy".into(), "notes".into()],
                            },
                            &cloud,
                        )),
                )
                .child(
                    row()
                        .child(cell(OpenFailure::TokenNeeded, &server))
                        .child(cell(OpenFailure::TokenRefused, &server)),
                )
                .child(row().child(cell(
                    OpenFailure::NoAccess {
                        holder: Holder::Token,
                        principal: None,
                        readable: Vec::new(),
                    },
                    &server,
                )))
        };
        v_flex()
            .id("design-gallery")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll()
            .p(px(space::PAGE))
            .gap(px(space::XXXL))
            .child(section(
                "A graph that cannot be read · one page per reason",
                pages,
            ))
            .child(
                h_flex()
                    .gap(px(space::XXXL))
                    .items_start()
                    .child(section("Spacing", scale))
                    .child(section("Radii", corners)),
            )
            .child(
                h_flex()
                    .gap(px(space::XXXL))
                    .items_start()
                    .child(section("Surfaces", surfaces))
                    .child(section("Text", texts)),
            )
            .child(
                h_flex()
                    .gap(px(space::XXXL))
                    .items_start()
                    .child(section("Left dock", sidebar))
                    .child(section(
                        "Grid card · header and data cells",
                        div().w(px(size::READING_WIDTH)).child(table),
                    )),
            )
            .child(section(
                "Empty state",
                div().w(px(size::STATE_DETAIL_WIDTH)).child(empty),
            ))
            .child(section(
                "Command palette · tray, inset groups, tiles, key caps",
                palette,
            ))
            .child(section(
                "Control chips · a toolbar's controls, set and not",
                chips,
            ))
            .child(section(
                "Property rows · values, lists, relationships, folds",
                div().w(px(size::INSPECTOR_WIDTH)).child(properties),
            ))
            .child(section("Buttons", buttons))
            .child(
                h_flex()
                    .gap(px(space::XXXL))
                    .items_start()
                    .child(section("Modal", modal))
                    .child(section("Menu", menu)),
            )
            .child(section("Loading and error states", states))
            .child(section(
                "Settings rows · segmented control",
                div().w(px(size::READING_WIDTH)).child(settings_rows),
            ))
            .child(section(
                "Activity",
                div().w(px(size::READING_WIDTH)).child(feed),
            ))
            .child(section(
                "Callout",
                div().w(px(size::MODAL_WIDTH)).child(
                    studio_ui::ds::callout(Severity::Error, "The query failed")
                        .description("Errors are the one place for a sentence."),
                ),
            ))
            .child(section("Agent work", agent_work(cx)))
    }
}

/// An agent's work as the design system draws it (spec 056): the working mark beside the
/// spinner, a timeline's tiles and rail, the context gauge, a request card, and the floating
/// card with the fade behind it.
fn agent_work(cx: &App) -> impl IntoElement {
    use studio_theme::agent::Tile;
    use studio_ui::ds::timeline;
    let mark = |icon: IconName, tile: Tile| {
        timeline::tile(
            tile,
            ds::icon::meta(icon).color(Color::Custom(timeline::tile_ink(tile, cx))),
            cx,
        )
    };
    let heading = |tile: gpui::Div, title: &'static str| {
        h_flex()
            .relative()
            .gap(px(space::MD))
            .py(px(space::XS))
            .child(tile)
            .child(text::muted(title))
    };
    let trace = v_flex()
        .w(px(size::FIELD_WIDE))
        .child(
            heading(
                mark(IconName::AiClaude, Tile::Claude),
                "Opus 5.5 worked for 24s",
            )
            .child(timeline::rail_from_heading(cx)),
        )
        .child(timeline::step(
            false,
            true,
            heading(mark(IconName::Terminal, Tile::Command), "Ran 3 commands"),
            cx,
        ))
        .child(timeline::step(
            false,
            false,
            div()
                .py(px(space::XS))
                .child(text::muted("The schema already supports this.")),
            cx,
        ))
        .child(timeline::step(
            true,
            true,
            heading(
                timeline::tile(Tile::Neutral, ds::working_mark(), cx),
                "Editing cards.rs",
            ),
            cx,
        ));
    let marks = h_flex()
        .gap(px(space::LG))
        .child(
            h_flex()
                .gap(px(space::SM))
                .child(ds::working_mark())
                .child(text::muted("Working")),
        )
        .child(
            h_flex()
                .gap(px(space::SM))
                .child(ds::spinner())
                .child(text::muted("Waiting")),
        )
        .child(
            h_flex()
                .gap(px(space::SM))
                .child(ds::gauge_ring(0.38, Color::Muted.color(cx)))
                .child(text::muted("38 % of the context")),
        )
        .child(mark(IconName::ToolPencil, Tile::Edit))
        .child(mark(IconName::MagnifyingGlass, Tile::Search))
        .child(mark(IconName::ZedAgent, Tile::Delegate))
        .child(mark(IconName::AiOpenAi, Tile::Codex));
    let answers = |id: &str| {
        h_flex()
            .gap(px(space::XS))
            .child(ds::button(format!("{id}-deny"), "Deny").variant(ds::Variant::Ghost))
            .child(ds::button(format!("{id}-allow"), "Allow once").variant(ds::Variant::Primary))
    };
    // A request card's title wraps to two lines and then ends in an ellipsis; its details are
    // closed until opened.
    let request = h_flex()
        .items_start()
        .gap(px(space::LG))
        .child(
            div().w(px(size::MODAL_WIDTH)).child(
                ds::request_card("g-request", IconName::Lock, Color::Warning, "Edit cards.rs")
                    .detail_row("Changes", "crates/type_table/src/cards.rs")
                    .actions(answers("g-request")),
            ),
        )
        .child(
            div().w(px(size::SIDEBAR_WIDTH)).child(
                ds::request_card(
                    "g-request-long",
                    IconName::Lock,
                    Color::Warning,
                    "Show the Project type in the table, then open each row and read the name of every person who contributes to it",
                )
                .detail_row("Runs in", "~/work/omnigraph-studio")
                .actions(answers("g-request-long")),
            ),
        );
    let composer = div()
        .relative()
        .w(px(size::MODAL_WIDTH))
        .h(px(size::PREVIEW_MAX_HEIGHT / 2.))
        .child(ds::bottom_fade(cx))
        .child(
            div().absolute().left_0().right_0().bottom_0().child(
                ds::floating_card(false, cx)
                    .p(px(space::LG))
                    .gap(px(space::MD))
                    .child(text::state("Ask, build, or describe a change…"))
                    // The composer's controls: its pills in a strip that may clip them, which
                    // keeps their outlines inside its clip (`ds::control_strip`).
                    .child(
                        h_flex()
                            .gap(px(space::XS))
                            .child(ds::icon_button("g-composer-add", IconName::Plus))
                            .child(
                                ds::control_strip()
                                    .flex_1()
                                    .gap(px(space::XS))
                                    .child(
                                        ds::value_select("g-composer-model", "Sonnet 5.5")
                                            .start_icon(ui::Icon::new(IconName::AiClaude)),
                                    )
                                    .child(
                                        ds::value_select("g-composer-access", "Ask first")
                                            .start_icon(ui::Icon::new(IconName::Lock)),
                                    ),
                            )
                            .child(ds::icon_button("g-composer-send", IconName::ArrowUp)),
                    ),
            ),
        );
    v_flex()
        .gap(px(space::LG))
        .child(marks)
        .child(trace)
        .child(request)
        .child(composer)
}

/// The tints of the gallery's sample graph: Company and Person drawn apart, as one graph draws
/// them.
fn demo_tints() -> studio_ui::TypeTints {
    studio_ui::TypeTints::of(["Company", "Person", "Project"])
}
