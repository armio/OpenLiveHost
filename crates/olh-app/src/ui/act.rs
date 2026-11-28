//! How a press on the screen reaches the app.
//!
//! The interface is drawn from a read-only picture of the engine each frame,
//! as before; what the user does arrives later, in event handlers. Each
//! handler holds an [`Act`]: through it, it changes the interface's own
//! state ([`UiState`]) and asks for [`Action`]s, which the app carries out
//! at once and then draws again.

use gpui_kit::{App as Gpui, ClickEvent, WeakEntity, Window};

use super::{Action, UiState};

/// A way back to the app from an event handler. Cheap to clone; every
/// handler keeps its own.
#[derive(Clone)]
pub struct Act(WeakEntity<crate::app::App>);

impl Act {
    pub fn new(app: WeakEntity<crate::app::App>) -> Self {
        Self(app)
    }

    /// Change the interface's state and ask for actions, as a panel did
    /// while drawing: `f` gets both, then the actions are carried out and
    /// the window is drawn again.
    pub fn update(&self, cx: &mut Gpui, f: impl FnOnce(&mut UiState, &mut Vec<Action>)) {
        let _ = self.0.update(cx, |app, cx| {
            let mut actions = Vec::new();
            f(&mut app.state, &mut actions);
            for action in actions {
                app.apply(action);
            }
            cx.notify();
        });
    }

    /// Reach the app itself, for what is neither an action nor the
    /// interface's state (the confirmation of an action, the keyboard).
    pub(crate) fn with_app(&self, cx: &mut Gpui, f: impl FnOnce(&mut crate::app::App)) {
        let _ = self.0.update(cx, |app, cx| {
            f(app);
            cx.notify();
        });
    }

    /// Ask for one action.
    pub fn send(&self, cx: &mut Gpui, action: Action) {
        self.update(cx, |_, actions| actions.push(action));
    }

    /// Change the interface's state only.
    pub fn state(&self, cx: &mut Gpui, f: impl FnOnce(&mut UiState)) {
        self.update(cx, |state, _| f(state));
    }

    /// A click handler that asks for the action `make` gives.
    pub fn click(
        &self,
        make: impl Fn() -> Action + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static {
        let act = self.clone();
        move |_, _, cx| act.send(cx, make())
    }

    /// A click handler that changes the interface's state and may ask for
    /// actions.
    pub fn click_with(
        &self,
        f: impl Fn(&mut UiState, &mut Vec<Action>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static {
        let act = self.clone();
        move |_, _, cx| act.update(cx, &f)
    }
}

/// What a panel draws with: the window, the app context for state that
/// lives between frames (text fields, menus), and the way back to the app.
pub struct Frame<'a> {
    pub window: &'a mut Window,
    pub cx: &'a mut Gpui,
    pub act: Act,
    /// The text fields drawn this frame: a press anywhere takes the
    /// keyboard from them (a press in one gives it straight back), so
    /// Space plays and stops again once typing is done.
    pub text_fields: Vec<gpui_kit::FocusHandle>,
}

impl<'a> Frame<'a> {
    /// A frame for drawing into: the window, the app context, the way back.
    pub fn new(window: &'a mut Window, cx: &'a mut Gpui, act: Act) -> Self {
        Self {
            window,
            cx,
            act,
            text_fields: Vec::new(),
        }
    }

    /// Count a text field as one, for [`Frame::text_fields`].
    pub fn text_field(&mut self, input: &gpui_kit::Entity<gpui_kit::component::input::InputState>) {
        use gpui_kit::Focusable;
        let handle = input.read(self.cx).focus_handle(self.cx);
        self.text_fields.push(handle);
    }

    /// A handler asking for an action; see [`Act::click`].
    pub fn click(
        &self,
        make: impl Fn() -> Action + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static {
        self.act.click(make)
    }

    /// A handler changing the interface's state; see [`Act::click_with`].
    pub fn click_with(
        &self,
        f: impl Fn(&mut UiState, &mut Vec<Action>) + 'static,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut Gpui) + 'static {
        self.act.click_with(f)
    }
}
