//! Render the desktop pages and update observations in existing widgets.

use crate::gui_automation::build_automation_page;
use crate::gui_backup::AuditRows;
use crate::gui_devices::build_devices_page;
use crate::gui_helpers::{UiCtx, array, s};
use crate::gui_home::{HomePage, build_home_page};
use crate::gui_settings::build_settings_page;
use crate::gui_snapshot::{older_than, same_layout};
use crate::gui_switch_tile::SwitchTile;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

pub struct PageWidgets {
    pub tabs: adw::ViewStack,
    pub root: gtk::Stack,
    pub offline: adw::StatusPage,
    pub status: gtk::Label,
    pub home: gtk::DropDown,
}

struct Rendered {
    ctx: UiCtx,
    switches: HashMap<String, Weak<SwitchTile>>,
    audit: AuditRows,
}

pub struct Pages {
    pub widgets: PageWidgets,
    rendered: RefCell<Option<Rendered>>,
    homes: RefCell<Vec<(String, String)>>,
    updating_homes: Cell<bool>,
    switching_tabs: Cell<bool>,
    active_tab: RefCell<String>,
}

impl Pages {
    pub fn new(widgets: PageWidgets) -> Self {
        Self {
            widgets,
            rendered: RefCell::new(None),
            homes: RefCell::new(Vec::new()),
            updating_homes: Cell::new(false),
            switching_tabs: Cell::new(false),
            active_tab: RefCell::new("home".to_owned()),
        }
    }

    pub fn selected_home(&self, index: u32) -> Option<String> {
        if self.updating_homes.get() {
            return None;
        }
        self.homes
            .borrow()
            .get(usize::try_from(index).ok()?)
            .map(|(id, _)| id.clone())
    }

    fn update_homes(&self, snapshot: &Value, selected: &str) {
        let homes: Vec<_> = array(snapshot, "homes")
            .iter()
            .map(|home| {
                let id = s(home, "id");
                let label = format!("{} ({id})", s(home, "name"));
                (id, label)
            })
            .collect();
        let index = homes
            .iter()
            .position(|(id, _)| id == selected)
            .and_then(|index| u32::try_from(index).ok())
            .unwrap_or(gtk::INVALID_LIST_POSITION);
        self.updating_homes.set(true);
        if *self.homes.borrow() != homes {
            let labels: Vec<&str> = homes.iter().map(|(_, label)| label.as_str()).collect();
            self.widgets
                .home
                .set_model(Some(&gtk::StringList::new(&labels)));
            *self.homes.borrow_mut() = homes;
        }
        if self.widgets.home.selected() != index {
            self.widgets.home.set_selected(index);
        }
        self.updating_homes.set(false);
    }

    pub fn switch_tab(&self, name: &str) {
        if self.widgets.tabs.child_by_name(name).is_some() {
            self.widgets.tabs.set_visible_child_name(name);
        }
    }

    pub fn active_tab_changed(&self) {
        if !self.switching_tabs.get()
            && let Some(name) = self.widgets.tabs.visible_child_name()
        {
            *self.active_tab.borrow_mut() = name.to_string();
        }
    }

    pub fn loading(&self) {
        self.widgets.status.set_text("Loading home…");
        self.widgets.status.set_tooltip_text(None);
        self.widgets.root.set_visible_child_name("loading");
        self.clear_pages();
    }

    pub fn offline(&self, error: &str) {
        self.widgets.status.set_text("Daemon offline");
        self.widgets.status.set_tooltip_text(Some(error));
        self.widgets.offline.set_description(Some(&format!(
            "{error}\n\nStart the controller daemon first:\n  tuyad\n  or: systemctl --user start tuyad.service"
        )));
        self.widgets.root.set_visible_child_name("offline");
        self.clear_pages();
    }

    pub fn is_older(&self, snapshot: &Value) -> bool {
        self.rendered
            .borrow()
            .as_ref()
            .is_some_and(|rendered| older_than(snapshot, &rendered.ctx.latest.borrow()))
    }

    pub fn apply(
        &self,
        snapshot: Rc<Value>,
        home: &str,
        make_context: impl FnOnce(Rc<Value>) -> UiCtx,
    ) {
        self.update_homes(&snapshot, home);
        if self.widgets.root.visible_child_name().as_deref() != Some("main") {
            self.widgets.status.set_text("Connected");
            self.widgets
                .status
                .set_tooltip_text(Some("Connected to tuyad"));
            self.widgets.root.set_visible_child_name("main");
        }
        {
            let mut rendered = self.rendered.borrow_mut();
            if let Some(rendered) = rendered.as_mut() {
                let same_layout = same_layout(&rendered.ctx.latest.borrow(), &snapshot);
                if same_layout {
                    rendered.update(snapshot);
                    return;
                }
            }
        }
        self.rebuild(make_context(snapshot));
    }

    fn clear_pages(&self) {
        self.switching_tabs.set(true);
        self.remove_tabs();
        self.rendered.borrow_mut().take();
        self.switching_tabs.set(false);
    }

    fn remove_tabs(&self) {
        while let Some(child) = self.widgets.tabs.first_child() {
            self.widgets.tabs.remove(&child);
        }
    }

    fn rebuild(&self, ctx: UiCtx) {
        self.switching_tabs.set(true);
        self.remove_tabs();
        let HomePage { widget, switches } = build_home_page(&ctx);
        let (settings, audit) = build_settings_page(&ctx);
        let tabs = &self.widgets.tabs;
        tabs.add_titled_with_icon(&widget, Some("home"), "Home", "go-home-symbolic");
        tabs.add_titled_with_icon(
            &build_devices_page(&ctx),
            Some("devices"),
            "Devices",
            "preferences-system-devices-symbolic",
        );
        tabs.add_titled_with_icon(
            &build_automation_page(&ctx),
            Some("automation"),
            "Scenes",
            "alarm-symbolic",
        );
        tabs.add_titled_with_icon(
            &settings,
            Some("settings"),
            "Settings",
            "emblem-system-symbolic",
        );
        self.switch_tab(&self.active_tab.borrow());
        self.switching_tabs.set(false);
        *self.rendered.borrow_mut() = Some(Rendered {
            ctx,
            switches,
            audit,
        });
    }
}

impl Rendered {
    fn update(&mut self, snapshot: Rc<Value>) {
        let previous = Rc::clone(&self.ctx.latest.borrow());
        if previous["channels"] != snapshot["channels"] {
            for channel in array(&snapshot, "channels") {
                if let Some(id) = channel["id"].as_str()
                    && let Some(tile) = self.switches.get(id).and_then(Weak::upgrade)
                {
                    tile.update(channel);
                }
            }
        }
        if previous["audit"] != snapshot["audit"] {
            self.audit.update(&snapshot);
        }
        *self.ctx.latest.borrow_mut() = snapshot;
    }
}
