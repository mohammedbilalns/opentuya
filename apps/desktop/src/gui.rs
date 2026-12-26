//! Main GTK4 / Libadwaita shell wired live to `tuyad` (zero demo/synthetic fixtures).

use crate::gui_automation::build_automation_page;
use crate::gui_devices::build_devices_page;
use crate::gui_helpers::{UiCtx, VoidCallback, s, spawn_ipc};
use crate::gui_home::build_home_page;
use crate::gui_settings::build_settings_page;
use crate::gui_shell::{
    HeaderWidgets, OfflineWidgets, ShellLayout, build_header, build_offline_page,
    build_shell_layout, wire_home_dropdown, wire_tab_stack,
};
use crate::gui_theme::{
    ThemeWiring, install_high_contrast_css, load_theme_prefs, wire_theme_controls,
};
use adw::glib;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;

pub(crate) fn build_main_window(app: &adw::Application, client: DesktopIpcClient) {
    let selected_home: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let active_tab: Rc<RefCell<String>> = Rc::new(RefCell::new("home".to_owned()));
    let room_filter: Rc<RefCell<String>> = Rc::new(RefCell::new("all".to_owned()));
    let theme_dark = Rc::new(RefCell::new(false));
    let high_contrast = Rc::new(RefCell::new(false));
    let updating_theme = Rc::new(RefCell::new(false));
    let syncing_tab = Rc::new(RefCell::new(false));
    let prefs_loaded = Rc::new(RefCell::new(false));
    let status_in_flight = Rc::new(std::cell::Cell::new(false));

    let HeaderWidgets {
        header,
        status_label,
        home_dropdown,
        refresh_btn,
        theme_btn,
    } = build_header();

    install_high_contrast_css();

    let view_stack = adw::ViewStack::new();
    view_stack.set_vexpand(true);
    let switcher_bar = adw::ViewSwitcherBar::builder()
        .stack(&view_stack)
        .reveal(true)
        .build();
    let main_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    main_box.set_vexpand(true);
    main_box.append(&view_stack);
    main_box.append(&switcher_bar);

    let OfflineWidgets {
        page: offline_page,
        retry_btn,
    } = build_offline_page();

    let ShellLayout {
        content_box,
        root_stack,
    } = build_shell_layout(&header, &main_box, &offline_page);

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("OpenTuya")
        .default_width(960)
        .default_height(720)
        .content(&content_box)
        .build();

    let refresh_cb: VoidCallback = Rc::new(RefCell::new(Box::new(|| {})));
    let switch_tab_slot = wire_tab_stack(
        view_stack.clone(),
        Rc::clone(&active_tab),
        Rc::clone(&syncing_tab),
    );
    let (apply_theme_slot, apply_contrast_slot) = wire_theme_controls(ThemeWiring {
        client: client.clone(),
        selected_home: Rc::clone(&selected_home),
        theme_dark: Rc::clone(&theme_dark),
        high_contrast: Rc::clone(&high_contrast),
        updating_theme: Rc::clone(&updating_theme),
        refresh: Rc::clone(&refresh_cb),
        theme_btn: theme_btn.clone(),
        window: window.clone(),
    });
    let home_ids_slot: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let updating_homes: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));

    let client_r = client.clone();
    let stack_r = view_stack.clone();
    let root_r = root_stack.clone();
    let offline_r = offline_page.clone();
    let status_r = status_label.clone();
    let dd_r = home_dropdown.clone();
    let btn_r = theme_btn.clone();
    let win_r = window.clone();
    let home_r = Rc::clone(&selected_home);
    let tab_r = Rc::clone(&active_tab);
    let room_r = Rc::clone(&room_filter);
    let dark_r = Rc::clone(&theme_dark);
    let contrast_r = Rc::clone(&high_contrast);
    let guard_r = Rc::clone(&updating_theme);
    let syncing_r = Rc::clone(&syncing_tab);
    let loaded_r = Rc::clone(&prefs_loaded);
    let ids_r = Rc::clone(&home_ids_slot);
    let upd_r = Rc::clone(&updating_homes);
    let cb_slot_r = Rc::clone(&refresh_cb);
    let switch_slot_r = Rc::clone(&switch_tab_slot);
    let apply_theme_r = Rc::clone(&apply_theme_slot);
    let apply_contrast_r = Rc::clone(&apply_contrast_slot);

    let do_refresh = move || {
        *syncing_r.borrow_mut() = true;
        while let Some(child) = stack_r.first_child() {
            stack_r.remove(&child);
        }
        let wanted = home_r.borrow().clone();
        match client_r.snapshot(wanted.as_deref()) {
            Ok(snap) => {
                let home_id = s(&snap, "selected_home_id");
                *home_r.borrow_mut() = Some(home_id.clone());
                let homes = snap
                    .get("homes")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let labels: Vec<String> = homes
                    .iter()
                    .map(|h| format!("{} ({})", s(h, "name"), s(h, "id")))
                    .collect();
                let ids: Vec<String> = homes.iter().map(|h| s(h, "id")).collect();
                let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                *upd_r.borrow_mut() = true;
                dd_r.set_model(Some(&gtk::StringList::new(&label_refs)));
                if let Some(pos) = ids.iter().position(|id| id == &home_id) {
                    dd_r.set_selected(u32::try_from(pos).unwrap_or(0));
                }
                *ids_r.borrow_mut() = ids;
                *upd_r.borrow_mut() = false;

                status_r.set_text("Connected");
                status_r.set_tooltip_text(Some("Connected to tuyad"));

                if !*loaded_r.borrow() {
                    *loaded_r.borrow_mut() = true;
                    load_theme_prefs(&snap, &dark_r, &contrast_r, &guard_r, &btn_r, &win_r);
                }

                let ctx = UiCtx {
                    client: client_r.clone(),
                    snapshot: snap,
                    home_id,
                    status_label: status_r.clone(),
                    refresh: Rc::clone(&cb_slot_r),
                    switch_tab: Rc::clone(&switch_slot_r),
                    room_filter: Rc::clone(&room_r),
                    theme_dark: Rc::clone(&dark_r),
                    high_contrast: Rc::clone(&contrast_r),
                    apply_theme: Rc::clone(&apply_theme_r),
                    apply_contrast: Rc::clone(&apply_contrast_r),
                };
                stack_r.add_titled_with_icon(
                    &build_home_page(&ctx),
                    Some("home"),
                    "Home",
                    "go-home-symbolic",
                );
                stack_r.add_titled_with_icon(
                    &build_devices_page(&ctx),
                    Some("devices"),
                    "Devices",
                    "preferences-system-devices-symbolic",
                );
                stack_r.add_titled_with_icon(
                    &build_automation_page(&ctx),
                    Some("automation"),
                    "Scenes",
                    "alarm-symbolic",
                );
                stack_r.add_titled_with_icon(
                    &build_settings_page(&ctx),
                    Some("settings"),
                    "Settings",
                    "emblem-system-symbolic",
                );
                let current = tab_r.borrow().clone();
                if stack_r.child_by_name(&current).is_some() {
                    stack_r.set_visible_child_name(&current);
                } else {
                    *tab_r.borrow_mut() = "home".to_owned();
                    stack_r.set_visible_child_name("home");
                }
                root_r.set_visible_child_name("main");
            }
            Err(err) => {
                status_r.set_text("Daemon offline");
                status_r.set_tooltip_text(Some(&err));
                offline_r.set_description(Some(&format!(
                    "{err}\n\nStart the controller daemon first:\n  tuyad\n  or: systemctl --user start tuyad.service"
                )));
                root_r.set_visible_child_name("offline");
            }
        }
        *syncing_r.borrow_mut() = false;
    };

    let snapshot_refresh: VoidCallback = Rc::new(RefCell::new(Box::new(do_refresh)));
    *refresh_cb.borrow_mut() = {
        let snap = Rc::clone(&snapshot_refresh);
        Box::new(move || (snap.borrow())())
    };

    let status_refresh: VoidCallback = {
        let refresh_snapshot = Rc::clone(&snapshot_refresh);
        let refresh_client = client.clone();
        let refresh_home = Rc::clone(&selected_home);
        let in_flight = Rc::clone(&status_in_flight);
        let btn_status = refresh_btn.clone();
        Rc::new(RefCell::new(Box::new(move || {
            if in_flight.replace(true) {
                return;
            }
            btn_status.set_sensitive(false);
            let refresh_after_status = Rc::clone(&refresh_snapshot);
            let in_flight_done = Rc::clone(&in_flight);
            let btn_done = btn_status.clone();
            spawn_ipc(
                refresh_client.clone(),
                "status",
                refresh_home.borrow().clone(),
                None,
                None,
                None,
                None,
                None,
                move |_| {
                    in_flight_done.set(false);
                    btn_done.set_sensitive(true);
                    (refresh_after_status.borrow())();
                },
            );
        })))
    };

    let cb_retry = Rc::clone(&status_refresh);
    retry_btn.connect_clicked(move |_| (cb_retry.borrow())());

    let cb_refresh = Rc::clone(&status_refresh);
    refresh_btn.connect_clicked(move |_| (cb_refresh.borrow())());

    let home_switch_cb: VoidCallback = {
        let snap = Rc::clone(&snapshot_refresh);
        let status = Rc::clone(&status_refresh);
        Rc::new(RefCell::new(Box::new(move || {
            (snap.borrow())();
            (status.borrow())();
        })))
    };
    wire_home_dropdown(
        home_dropdown.clone(),
        Rc::clone(&home_ids_slot),
        Rc::clone(&selected_home),
        Rc::clone(&updating_homes),
        Rc::clone(&room_filter),
        home_switch_cb,
    );

    let content_for_close = content_box.clone();
    window.connect_close_request(move |win| {
        while let Some(child) = content_for_close.first_child() {
            content_for_close.remove(&child);
        }
        win.set_content(gtk::Widget::NONE);
        glib::Propagation::Proceed
    });

    (snapshot_refresh.borrow())();
    (status_refresh.borrow())();
    window.present();
}
