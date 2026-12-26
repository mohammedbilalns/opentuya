//! Main GTK4 / Libadwaita shell wired live to `tuyad` (zero demo/synthetic fixtures).

use crate::gui_admin::{build_backup_audit_page, build_cloud_page, build_inspector_page};
use crate::gui_automation::build_automation_page;
use crate::gui_controls::{build_favourites_page, build_groups_page, build_rooms_page};
use crate::gui_devices::build_devices_page;
use crate::gui_helpers::{UiCtx, action_btn, s};
use adw::glib;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::ipc_client::DesktopIpcClient;
use tuya_desktop::model::NARROW_WIDTH_PX;

const APP_ID: &str = "dev.opentuya.Desktop";

const HIGH_CONTRAST_CSS: &str = "
.high-contrast-root button, .high-contrast-root row {
  outline: 2px solid currentColor;
  font-weight: 600;
}
";

const NAV_ITEMS: [(&str, &str); 9] = [
    ("favourites", "Favourites"),
    ("rooms", "Controls & Rooms"),
    ("devices", "Devices & Import"),
    ("groups", "Groups"),
    ("automation", "Scenes & Automation"),
    ("sharing", "Homes & Sharing"),
    ("cloud", "Cloud & Native Sharing"),
    ("inspector", "Inspector & Profiles"),
    ("backup", "Backup & Audit"),
];

pub fn run_gtk(client: DesktopIpcClient) -> i32 {
    let app = adw::Application::builder().application_id(APP_ID).build();
    let shared_client = Rc::new(client);

    app.connect_activate(move |app| {
        build_main_window(app, (*shared_client).clone());
    });

    if app.run() == glib::ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

fn build_main_window(app: &adw::Application, client: DesktopIpcClient) {
    let selected_home: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let active_page: Rc<RefCell<String>> = Rc::new(RefCell::new("favourites".to_owned()));

    let status_label = gtk::Label::new(Some("Connecting…"));
    status_label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status_label.set_max_width_chars(22);
    let home_dropdown = gtk::DropDown::new(None::<gtk::StringList>, gtk::Expression::NONE);
    home_dropdown.set_tooltip_text(Some("Select home"));
    home_dropdown.set_hexpand(false);
    let refresh_btn = action_btn("Refresh", false);
    let theme_btn = gtk::ToggleButton::with_label("Dark");
    theme_btn.set_valign(gtk::Align::Center);
    let contrast_btn = gtk::ToggleButton::with_label("Contrast");
    contrast_btn.set_valign(gtk::Align::Center);

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&home_dropdown));
    header.pack_start(&status_label);
    header.pack_end(&contrast_btn);
    header.pack_end(&theme_btn);
    header.pack_end(&refresh_btn);

    let sidebar_list = gtk::ListBox::new();
    sidebar_list.set_selection_mode(gtk::SelectionMode::Single);
    sidebar_list.add_css_class("navigation-sidebar");
    for (_, label) in NAV_ITEMS {
        let row = adw::ActionRow::builder()
            .use_markup(false)
            .title(label)
            .build();
        row.set_focusable(true);
        sidebar_list.append(&row);
    }
    let sidebar_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&sidebar_list)
        .vexpand(true)
        .build();
    let sidebar_page = adw::NavigationPage::builder()
        .title("OpenTuya")
        .child(&sidebar_scroll)
        .build();

    let content_stack = gtk::Stack::new();
    content_stack.set_hexpand(true);
    let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_box.append(&header);
    content_box.append(&content_stack);
    let content_page = adw::NavigationPage::builder()
        .title("OpenTuya")
        .child(&content_box)
        .build();
    let split_view = adw::NavigationSplitView::builder()
        .min_sidebar_width(200.0)
        .max_sidebar_width(240.0)
        .sidebar_width_fraction(0.24)
        .sidebar(&sidebar_page)
        .content(&content_page)
        .build();

    let provider = gtk::CssProvider::new();
    provider.load_from_string(HIGH_CONTRAST_CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("OpenTuya")
        .default_width(1040)
        .default_height(680)
        .content(&split_view)
        .build();

    let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        f64::from(NARROW_WIDTH_PX),
        adw::LengthUnit::Px,
    ));
    breakpoint.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(breakpoint);

    let refresh_cb: Rc<RefCell<Box<dyn Fn()>>> = Rc::new(RefCell::new(Box::new(|| {})));
    let home_ids_slot: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let updating_homes: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));

    let client_r = client.clone();
    let stack_r = content_stack.clone();
    let status_r = status_label.clone();
    let dd_r = home_dropdown.clone();
    let home_r = Rc::clone(&selected_home);
    let page_r = Rc::clone(&active_page);
    let ids_r = Rc::clone(&home_ids_slot);
    let upd_r = Rc::clone(&updating_homes);
    let cb_slot_r = Rc::clone(&refresh_cb);

    let do_refresh = move || {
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
                let ctx = UiCtx {
                    client: client_r.clone(),
                    snapshot: snap,
                    home_id,
                    status_label: status_r.clone(),
                    refresh: Rc::clone(&cb_slot_r),
                };
                stack_r.add_named(&build_favourites_page(&ctx), Some("favourites"));
                stack_r.add_named(&build_rooms_page(&ctx), Some("rooms"));
                stack_r.add_named(&build_devices_page(&ctx), Some("devices"));
                stack_r.add_named(&build_groups_page(&ctx), Some("groups"));
                stack_r.add_named(&build_automation_page(&ctx), Some("automation"));
                stack_r.add_named(
                    &crate::gui_sharing::build_sharing_page(&ctx),
                    Some("sharing"),
                );
                stack_r.add_named(&build_cloud_page(&ctx), Some("cloud"));
                stack_r.add_named(&build_inspector_page(&ctx), Some("inspector"));
                stack_r.add_named(&build_backup_audit_page(&ctx), Some("backup"));
                let cur = page_r.borrow().clone();
                stack_r.set_visible_child_name(&cur);
            }
            Err(err) => {
                status_r.set_text("Daemon offline");
                let retry_btn = action_btn("Retry Connection", true);
                let cb_retry = Rc::clone(&cb_slot_r);
                retry_btn.connect_clicked(move |_| (cb_retry.borrow())());
                let page = adw::StatusPage::builder()
                    .title("tuyad is offline")
                    .description(format!(
                        "{err}\n\nStart the controller daemon first:\n  tuyad\n  or: systemctl --user start tuyad.service"
                    ))
                    .child(&retry_btn)
                    .build();
                stack_r.add_named(&page, Some("offline"));
                stack_r.set_visible_child_name("offline");
            }
        }
    };

    *refresh_cb.borrow_mut() = Box::new(do_refresh);

    let stack_nav = content_stack.clone();
    let page_nav = Rc::clone(&active_page);
    sidebar_list.connect_row_selected(move |_, row| {
        let idx = usize::try_from(row.map_or(0, |r| r.index())).unwrap_or(0);
        if let Some((key, _)) = NAV_ITEMS.get(idx) {
            *page_nav.borrow_mut() = (*key).to_owned();
            if stack_nav.child_by_name(key).is_some() {
                stack_nav.set_visible_child_name(key);
            }
        }
    });

    let cb_dd = Rc::clone(&refresh_cb);
    let ids_dd = Rc::clone(&home_ids_slot);
    let home_dd = Rc::clone(&selected_home);
    let upd_dd = Rc::clone(&updating_homes);
    home_dropdown.connect_selected_notify(move |dd| {
        if *upd_dd.borrow() {
            return;
        }
        let idx = usize::try_from(dd.selected()).unwrap_or(0);
        if let Some(id) = ids_dd.borrow().get(idx).cloned() {
            *home_dd.borrow_mut() = Some(id);
            (cb_dd.borrow())();
        }
    });

    let cb_ref = Rc::clone(&refresh_cb);
    refresh_btn.connect_clicked(move |_| (cb_ref.borrow())());

    let client_t = client.clone();
    let home_t = Rc::clone(&selected_home);
    let contrast_t = contrast_btn.clone();
    theme_btn.connect_toggled(move |btn| {
        let mode = if btn.is_active() {
            adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
            "dark"
        } else {
            adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
            "light"
        };
        let _ = client_t.call(
            "prefs.save",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "theme": mode,
                "high_contrast": contrast_t.is_active(),
                "last_home_id": *home_t.borrow(),
            })),
        );
    });

    let win_c = window.clone();
    let client_c = client;
    let home_c = selected_home;
    let theme_c = theme_btn;
    contrast_btn.connect_toggled(move |btn| {
        if btn.is_active() {
            win_c.add_css_class("high-contrast-root");
        } else {
            win_c.remove_css_class("high-contrast-root");
        }
        let _ = client_c.call(
            "prefs.save",
            None,
            None,
            None,
            None,
            None,
            Some(json!({
                "theme": if theme_c.is_active() { "dark" } else { "light" },
                "high_contrast": btn.is_active(),
                "last_home_id": *home_c.borrow(),
            })),
        );
    });

    let content_for_close = content_stack;
    window.connect_close_request(move |win| {
        while let Some(child) = content_for_close.first_child() {
            content_for_close.remove(&child);
        }
        win.set_content(gtk::Widget::NONE);
        glib::Propagation::Proceed
    });

    // Load live daemon state on open (zero demo fixtures).
    (refresh_cb.borrow())();
    window.present();
}
