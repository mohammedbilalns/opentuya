//! Main GTK / Libadwaita shell wired to the local controller.

use crate::gui_helpers::VoidCallback;
use crate::gui_ipc::IpcWorker;
use crate::gui_pages::{PageWidgets, Pages};
use crate::gui_refresh::WindowState;
use crate::gui_shell::{
    HeaderWidgets, OfflineWidgets, ShellLayout, build_header, build_offline_page,
    build_shell_layout,
};
use crate::gui_subscription::Subscription;
use crate::gui_theme::{ThemeWiring, install_high_contrast_css, wire_theme_controls};
use adw::glib;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::io;
use std::rc::{Rc, Weak};
use tuya_desktop::ipc_client::DesktopIpcClient;

pub(crate) fn build_main_window(
    app: &adw::Application,
    client: DesktopIpcClient,
) -> io::Result<()> {
    let requests = IpcWorker::new(&client, 3, 12)?;
    let status_worker = IpcWorker::new(&client, 1, 1)?;
    let (subscription, updates) = match Subscription::start(client) {
        Ok((subscription, updates)) => (Some(subscription), Some(updates)),
        Err(_) => (None, None),
    };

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

    let state = Rc::new_cyclic(|state: &Weak<WindowState>| {
        let selected_home = Rc::new(RefCell::new(None));
        let theme_dark = Rc::new(RefCell::new(false));
        let high_contrast = Rc::new(RefCell::new(false));
        let updating_theme = Rc::new(RefCell::new(false));
        let refresh: VoidCallback = {
            let state = state.clone();
            Rc::new(move || {
                if let Some(state) = state.upgrade() {
                    state.reload();
                }
            })
        };
        let (apply_theme, apply_contrast) = wire_theme_controls(ThemeWiring {
            client: requests.clone(),
            selected_home: Rc::clone(&selected_home),
            theme_dark: Rc::clone(&theme_dark),
            high_contrast: Rc::clone(&high_contrast),
            updating_theme: Rc::clone(&updating_theme),
            refresh: Rc::clone(&refresh),
            theme_btn: theme_btn.clone(),
            window: window.clone(),
            status_label: status_label.clone(),
        });
        WindowState {
            pages: Pages::new(PageWidgets {
                tabs: view_stack.clone(),
                root: root_stack,
                offline: offline_page,
                status: status_label,
                home: home_dropdown.clone(),
            }),
            selected_home,
            room_filter: Rc::new(RefCell::new("all".to_owned())),
            theme_dark,
            high_contrast,
            updating_theme,
            apply_theme,
            apply_contrast,
            refresh_btn: refresh_btn.clone(),
            theme_btn,
            window: window.downgrade(),
            client: requests,
            status_worker,
            subscription: RefCell::new(subscription),
            refresh,
            refresh_state: Default::default(),
        }
    });
    {
        let state = Rc::downgrade(&state);
        home_dropdown.connect_selected_notify(move |dropdown| {
            if let Some(state) = state.upgrade() {
                state.choose_home(dropdown.selected());
            }
        });
    }
    {
        let state = Rc::downgrade(&state);
        view_stack.connect_visible_child_name_notify(move |_| {
            if let Some(state) = state.upgrade() {
                state.pages.active_tab_changed();
            }
        });
    }
    for button in [refresh_btn, retry_btn] {
        let state = Rc::downgrade(&state);
        button.connect_clicked(move |_| {
            if let Some(state) = state.upgrade() {
                state.status();
            }
        });
    }
    if let Some(mut updates) = updates {
        let state = Rc::downgrade(&state);
        glib::MainContext::default().spawn_local(async move {
            while let Some(update) = updates.next().await {
                let Some(state) = state.upgrade() else {
                    return;
                };
                state.observe(update);
            }
        });
    }
    {
        let state = Rc::clone(&state);
        window.connect_close_request(move |window| {
            state.close();
            window.set_content(gtk::Widget::NONE);
            glib::Propagation::Proceed
        });
    }

    state.reload();
    state.status();
    window.present();
    Ok(())
}
