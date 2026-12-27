//! Coordinate cached snapshots, explicit status refreshes, and live observations.

use crate::gui_helpers::{ToggleCallback, UiCtx, VoidCallback, spawn_ipc};
use crate::gui_ipc::{IPC_BUSY, IpcWorker};
use crate::gui_pages::Pages;
use crate::gui_subscription::{Subscription, SubscriptionHome, SubscriptionUpdate};
use crate::gui_theme::load_theme_prefs;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Default)]
struct RefreshQueue {
    running: Cell<bool>,
    pending: Cell<bool>,
}

impl RefreshQueue {
    fn start(&self) -> bool {
        if self.running.replace(true) {
            self.pending.set(true);
            return false;
        }
        true
    }

    fn complete(&self) -> bool {
        self.running.set(false);
        self.pending.replace(false)
    }
}

pub struct WindowState {
    pub pages: Pages,
    pub selected_home: Rc<RefCell<Option<String>>>,
    pub room_filter: Rc<RefCell<String>>,
    pub theme_dark: Rc<RefCell<bool>>,
    pub high_contrast: Rc<RefCell<bool>>,
    pub updating_theme: Rc<RefCell<bool>>,
    pub apply_theme: ToggleCallback,
    pub apply_contrast: ToggleCallback,
    pub refresh_btn: gtk::Button,
    pub theme_btn: gtk::ToggleButton,
    pub window: gtk::glib::WeakRef<adw::ApplicationWindow>,
    pub client: IpcWorker,
    pub status_worker: IpcWorker,
    pub subscription: RefCell<Option<Subscription>>,
    pub refresh: VoidCallback,
    pub refresh_state: RefreshState,
}

#[derive(Default)]
pub struct RefreshState {
    home_generation: Rc<Cell<u64>>,
    cache_epoch: Cell<u64>,
    cached: RefreshQueue,
    status: RefreshQueue,
    prefs_loaded: Cell<bool>,
}

impl WindowState {
    pub fn close(&self) {
        self.invalidate_home();
        self.subscription.borrow_mut().take();
        self.client.close();
        self.status_worker.close();
    }

    pub fn choose_home(self: &Rc<Self>, position: u32) {
        let Some(home) = self.pages.selected_home(position) else {
            return;
        };
        if self.selected_home.borrow().as_deref() == Some(&home) {
            return;
        }
        self.invalidate_home();
        *self.selected_home.borrow_mut() = Some(home);
        self.pages.loading();
        self.reload();
        self.status();
    }

    fn invalidate_home(&self) {
        let generation = &self.refresh_state.home_generation;
        generation.set(generation.get().wrapping_add(1));
        *self.room_filter.borrow_mut() = "all".to_owned();
        if let Some(subscription) = self.subscription.borrow().as_ref() {
            subscription.select(None);
        }
    }

    pub fn reload(self: &Rc<Self>) {
        let epoch = &self.refresh_state.cache_epoch;
        epoch.set(epoch.get().wrapping_add(1));
        self.request(false);
    }

    pub fn status(self: &Rc<Self>) {
        self.request(true);
    }

    fn queue(&self, status: bool) -> &RefreshQueue {
        if status {
            &self.refresh_state.status
        } else {
            &self.refresh_state.cached
        }
    }

    fn request(self: &Rc<Self>, status: bool) {
        if !self.queue(status).start() {
            return;
        }
        let (op, worker) = if status {
            self.refresh_btn.set_sensitive(false);
            ("status", self.status_worker.clone())
        } else {
            ("ui.snapshot", self.client.clone())
        };
        let generation = self.refresh_state.home_generation.get();
        let epoch = self.refresh_state.cache_epoch.get();
        let weak = Rc::downgrade(self);
        spawn_ipc(
            worker,
            op,
            self.selected_home.borrow().clone(),
            None,
            None,
            None,
            None,
            None,
            move |reply| {
                let Some(window) = weak.upgrade() else {
                    return;
                };
                let pending = window.queue(status).complete();
                if status && !pending {
                    window.refresh_btn.set_sensitive(true);
                }
                if generation == window.refresh_state.home_generation.get()
                    && epoch == window.refresh_state.cache_epoch.get()
                {
                    window.apply_reply(reply, status);
                }
                if pending {
                    window.request(status);
                }
            },
        );
    }

    fn apply_reply(self: &Rc<Self>, reply: Result<Value, String>, status: bool) {
        let snapshot = reply.and_then(|mut frame| {
            frame
                .as_object_mut()
                .and_then(|fields| fields.remove("data"))
                .filter(|value| value["selected_home_id"].as_str().is_some())
                .ok_or_else(|| "daemon snapshot missing its selected home".to_owned())
        });
        match snapshot {
            Ok(snapshot) => self.apply(snapshot),
            Err(_) if status => self.reload(),
            Err(error) if error == IPC_BUSY => {
                self.pages.widgets.status.set_text("Desktop busy");
                self.pages.widgets.status.set_tooltip_text(Some(&error));
            }
            Err(error) => self.pages.offline(&error),
        }
    }

    pub fn observe(self: &Rc<Self>, update: SubscriptionUpdate) {
        if update.home.generation == self.refresh_state.home_generation.get()
            && self.selected_home.borrow().as_deref() == Some(&update.home.id)
            && update.snapshot["selected_home_id"].as_str() == Some(&update.home.id)
        {
            self.apply(update.snapshot);
        }
    }

    fn apply(self: &Rc<Self>, snapshot: Value) {
        if self.pages.is_older(&snapshot) {
            return;
        }
        let Some(home) = snapshot["selected_home_id"].as_str().map(str::to_owned) else {
            return;
        };
        let changed = self
            .selected_home
            .borrow()
            .as_ref()
            .is_some_and(|id| id != &home);
        if changed {
            self.invalidate_home();
        }
        *self.selected_home.borrow_mut() = Some(home.clone());
        if let Some(subscription) = self.subscription.borrow().as_ref() {
            subscription.select(Some(SubscriptionHome {
                id: home.clone(),
                generation: self.refresh_state.home_generation.get(),
            }));
        }
        if !self.refresh_state.prefs_loaded.replace(true)
            && let Some(window) = self.window.upgrade()
        {
            load_theme_prefs(
                &snapshot,
                &self.theme_dark,
                &self.high_contrast,
                &self.updating_theme,
                &self.theme_btn,
                &window,
            );
        }
        self.pages.apply(Rc::new(snapshot), &home, |snapshot| {
            let weak = Rc::downgrade(self);
            UiCtx {
                client: self.client.clone(),
                latest: Rc::new(RefCell::new(Rc::clone(&snapshot))),
                snapshot,
                generation: self.refresh_state.home_generation.get(),
                current_generation: Rc::clone(&self.refresh_state.home_generation),
                home_id: home.clone(),
                status_label: self.pages.widgets.status.clone(),
                refresh: Rc::clone(&self.refresh),
                switch_tab: Rc::new(move |name| {
                    if let Some(window) = weak.upgrade() {
                        window.pages.switch_tab(name);
                    }
                }),
                room_filter: Rc::clone(&self.room_filter),
                theme_dark: Rc::clone(&self.theme_dark),
                high_contrast: Rc::clone(&self.high_contrast),
                apply_theme: Rc::clone(&self.apply_theme),
                apply_contrast: Rc::clone(&self.apply_contrast),
            }
        });
    }
}
