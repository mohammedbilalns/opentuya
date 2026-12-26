//! Header bar, tab navigation, and home selector wiring for the main shell.

use crate::gui::build_main_window;
use crate::gui_helpers::{TabCallback, VoidCallback, action_btn};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;

pub const APP_ID: &str = "dev.opentuya.Desktop";

pub fn run_gtk(client: DesktopIpcClient) -> i32 {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |app| {
        build_main_window(app, client.clone());
    });
    let argv0 = std::env::args_os()
        .next()
        .map(|arg| arg.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tuya-desktop".to_owned());
    if app.run_with_args(&[argv0]) == adw::glib::ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

pub struct HeaderWidgets {
    pub header: adw::HeaderBar,
    pub status_label: gtk::Label,
    pub home_dropdown: gtk::DropDown,
    pub refresh_btn: gtk::Button,
    pub theme_btn: gtk::ToggleButton,
}

pub fn build_header() -> HeaderWidgets {
    let status_label = gtk::Label::new(Some("Connecting…"));
    status_label.set_margin_start(6);
    status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status_label.set_max_width_chars(22);
    let home_dropdown = gtk::DropDown::new(None::<gtk::StringList>, gtk::Expression::NONE);
    home_dropdown.set_tooltip_text(Some("Select home"));
    let refresh_btn = gtk::Button::from_icon_name("view-refresh-symbolic");
    refresh_btn.set_tooltip_text(Some("Refresh"));
    refresh_btn.set_valign(gtk::Align::Center);
    let theme_btn = gtk::ToggleButton::new();
    theme_btn.set_icon_name("weather-clear-symbolic");
    theme_btn.set_tooltip_text(Some("Dark theme"));
    theme_btn.set_valign(gtk::Align::Center);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&home_dropdown));
    header.pack_start(&status_label);
    header.pack_end(&theme_btn);
    header.pack_end(&refresh_btn);
    HeaderWidgets {
        header,
        status_label,
        home_dropdown,
        refresh_btn,
        theme_btn,
    }
}

pub fn wire_tab_stack(
    view_stack: adw::ViewStack,
    active_tab: Rc<RefCell<String>>,
    syncing_tab: Rc<RefCell<bool>>,
) -> TabCallback {
    let switch_tab_slot: TabCallback = Rc::new(RefCell::new(Box::new(|_| {})));
    {
        let stack_t = view_stack.clone();
        let tab_t = Rc::clone(&active_tab);
        let syncing_t = Rc::clone(&syncing_tab);
        *switch_tab_slot.borrow_mut() = Box::new(move |name: &str| {
            if stack_t.child_by_name(name).is_some() {
                *tab_t.borrow_mut() = name.to_owned();
                *syncing_t.borrow_mut() = true;
                stack_t.set_visible_child_name(name);
                *syncing_t.borrow_mut() = false;
            }
        });
    }
    let tab_t = Rc::clone(&active_tab);
    let syncing_t = Rc::clone(&syncing_tab);
    view_stack.connect_visible_child_name_notify(move |stack| {
        if *syncing_t.borrow() {
            return;
        }
        if let Some(name) = stack.visible_child_name() {
            *tab_t.borrow_mut() = name.to_string();
        }
    });
    switch_tab_slot
}

pub fn wire_home_dropdown(
    home_dropdown: gtk::DropDown,
    home_ids: Rc<RefCell<Vec<String>>>,
    selected_home: Rc<RefCell<Option<String>>>,
    updating_homes: Rc<RefCell<bool>>,
    room_filter: Rc<RefCell<String>>,
    refresh: VoidCallback,
) {
    home_dropdown.connect_selected_notify(move |dd| {
        if *updating_homes.borrow() {
            return;
        }
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        let next_id = home_ids.borrow().get(idx).cloned();
        if let Some(id) = next_id {
            *selected_home.borrow_mut() = Some(id);
            *room_filter.borrow_mut() = "all".to_owned();
            (refresh.borrow())();
        }
    });
}

pub struct OfflineWidgets {
    pub page: adw::StatusPage,
    pub retry_btn: gtk::Button,
}

pub fn build_offline_page() -> OfflineWidgets {
    let page = adw::StatusPage::builder()
        .icon_name("network-offline-symbolic")
        .title("tuyad is offline")
        .description("Start the controller daemon and try again.")
        .build();
    let retry_btn = action_btn("Retry Connection", true);
    page.set_child(Some(&retry_btn));
    OfflineWidgets { page, retry_btn }
}

pub struct ShellLayout {
    pub content_box: gtk::Box,
    pub root_stack: gtk::Stack,
}

pub fn build_shell_layout(
    header: &adw::HeaderBar,
    main_box: &gtk::Box,
    offline_page: &adw::StatusPage,
) -> ShellLayout {
    let root_stack = gtk::Stack::new();
    root_stack.set_vexpand(true);
    root_stack.add_named(main_box, Some("main"));
    root_stack.add_named(offline_page, Some("offline"));
    let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_box.append(header);
    content_box.append(&root_stack);
    ShellLayout {
        content_box,
        root_stack,
    }
}
