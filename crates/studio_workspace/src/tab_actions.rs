//! The actions a kind of tab handles itself, in one list per kind (spec 055): its render listens
//! for each while it is drawn, as the keyboard reaches it, and a call named to the tab runs each
//! on the tab wherever it is, in front of its pane or behind another (`Item::run_named`). One
//! list, so the two routes cannot offer different actions.

use std::any::TypeId;

use gpui::{Action, Context, InteractiveElement, Interactivity, WeakEntity, Window};

type Listen<T> = Box<dyn Fn(&mut Interactivity, WeakEntity<T>) + Send + Sync>;
type Run<T> = Box<dyn Fn(&mut T, &dyn Action, &mut Window, &mut Context<T>) + Send + Sync>;

struct TabAction<T> {
    type_id: TypeId,
    listen: Listen<T>,
    run: Run<T>,
}

/// The actions a tab of type `T` handles itself, each with its handler.
pub struct TabActions<T: 'static> {
    actions: Vec<TabAction<T>>,
}

impl<T: 'static> Default for TabActions<T> {
    fn default() -> Self {
        Self {
            actions: Vec::new(),
        }
    }
}

impl<T: 'static> TabActions<T> {
    /// The tab handles `A` with `handler`.
    pub fn with<A: Action>(
        mut self,
        handler: fn(&mut T, &A, &mut Window, &mut Context<T>),
    ) -> Self {
        self.actions.push(TabAction {
            type_id: TypeId::of::<A>(),
            listen: Box::new(move |interactivity, tab| {
                interactivity.on_action::<A>(move |action, window, cx| {
                    tab.update(cx, |tab, cx| handler(tab, action, window, cx))
                        .ok();
                });
            }),
            run: Box::new(move |tab, action, window, cx| {
                if let Some(action) = action.as_any().downcast_ref::<A>() {
                    handler(tab, action, window, cx);
                }
            }),
        });
        self
    }

    /// `element` listening for every action of the list, on the tab `tab`: the keyboard's route,
    /// while the element is drawn.
    pub fn listen<E: InteractiveElement>(&self, mut element: E, tab: WeakEntity<T>) -> E {
        for action in &self.actions {
            (action.listen)(element.interactivity(), tab.clone());
        }
        element
    }

    /// Runs `action` on `tab` when the list has it; whether it did. A call named to a tab runs
    /// it so, whether or not the tab is drawn.
    pub fn run(
        &self,
        tab: &mut T,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> bool {
        let type_id = action.as_any().type_id();
        match self.actions.iter().find(|entry| entry.type_id == type_id) {
            Some(entry) => {
                (entry.run)(tab, action, window, cx);
                true
            }
            None => false,
        }
    }

    /// Whether the list has `action`.
    pub fn has(&self, action: &dyn Action) -> bool {
        let type_id = action.as_any().type_id();
        self.actions.iter().any(|entry| entry.type_id == type_id)
    }
}
