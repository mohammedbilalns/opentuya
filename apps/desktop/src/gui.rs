//! GTK4 / Libadwaita desktop shell compiled when `--features gtk` is enabled.

use adw::glib;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use std::cell::RefCell;
use std::rc::Rc;
use tuya_desktop::model::{NARROW_WIDTH_PX, ScreenState, ThemeChoice, WindowState};

const APP_ID: &str = "dev.opentuya.Desktop";

const HIGH_CONTRAST_CSS: &str = "
.high-contrast-root button, .high-contrast-root row {
  outline: 2px solid currentColor;
  font-weight: 600;
}
";

pub fn run_gtk(initial: WindowState) -> i32 {
    let app = adw::Application::builder().application_id(APP_ID).build();
    let shared_seed = Rc::new(RefCell::new(Some(initial)));

    app.connect_activate(move |app| {
        let state = shared_seed
            .borrow_mut()
            .take()
            .or_else(|| WindowState::from_synthetic_fixtures().ok());
        let Some(state) = state else {
            return;
        };
        build_main_window(app, state);
    });

    if app.run() == glib::ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

fn build_main_window(app: &adw::Application, initial: WindowState) {
    let window_state = Rc::new(RefCell::new(Some(initial)));

    let home_model = gtk::StringList::new(&["Example Home (h_syn_main)"]);
    let home_dropdown = gtk::DropDown::new(Some(home_model), gtk::Expression::NONE);
    home_dropdown.set_tooltip_text(Some("Select home"));
    home_dropdown.update_property(&[gtk::accessible::Property::Label("Home selector")]);

    let status_label = gtk::Label::new(Some("Connected (simulated)"));
    let theme_btn = gtk::ToggleButton::with_label("Dark");
    theme_btn.set_tooltip_text(Some("Toggle dark theme"));
    let contrast_btn = gtk::ToggleButton::with_label("Contrast");
    contrast_btn.set_tooltip_text(Some("Toggle high contrast"));

    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&home_dropdown));
    header.pack_start(&status_label);
    header.pack_end(&contrast_btn);
    header.pack_end(&theme_btn);

    let sidebar_list = gtk::ListBox::new();
    sidebar_list.set_selection_mode(gtk::SelectionMode::Single);
    sidebar_list.add_css_class("navigation-sidebar");
    for label in ["Favourites", "Rooms", "Groups", "Inspector & Diagnostics"] {
        let row = adw::ActionRow::builder().title(label).build();
        row.set_focusable(true);
        sidebar_list.append(&row);
    }

    let sidebar_page = adw::NavigationPage::builder()
        .title("OpenTuya")
        .child(&sidebar_list)
        .build();

    let content_stack = gtk::Stack::new();
    if let Some(st) = window_state.borrow().as_ref() {
        content_stack.add_named(&build_channels_page(st), Some("channels"));
        content_stack.add_named(&build_groups_page(st), Some("groups"));
        content_stack.add_named(&build_inspector_page(st), Some("inspector"));
        content_stack.add_named(&build_status_page(st.screen_state), Some("status"));
    }
    content_stack.set_visible_child_name("channels");

    let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content_box.append(&header);
    content_box.append(&content_stack);

    let content_page = adw::NavigationPage::builder()
        .title("Controls")
        .child(&content_box)
        .build();

    let split_view = adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(&content_page)
        .build();

    let stack_for_nav = content_stack.clone();
    sidebar_list.connect_row_selected(move |_, row| {
        let idx = row.map_or(0, |r| r.index());
        match idx {
            2 => stack_for_nav.set_visible_child_name("groups"),
            3 => stack_for_nav.set_visible_child_name("inspector"),
            _ => stack_for_nav.set_visible_child_name("channels"),
        }
    });

    let provider = gtk::CssProvider::new();
    provider.load_from_string(HIGH_CONTRAST_CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    let state_for_theme = Rc::clone(&window_state);
    theme_btn.connect_toggled(move |btn| {
        let choice = if btn.is_active() {
            adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
            ThemeChoice::Dark
        } else {
            adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);
            ThemeChoice::Light
        };
        if let Some(st) = state_for_theme.borrow_mut().as_mut() {
            st.theme = choice;
        }
    });

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("OpenTuya")
        .default_width(920)
        .default_height(620)
        .content(&split_view)
        .build();

    let win_for_contrast = window.clone();
    let state_for_contrast = Rc::clone(&window_state);
    contrast_btn.connect_toggled(move |btn| {
        if btn.is_active() {
            win_for_contrast.add_css_class("high-contrast-root");
        } else {
            win_for_contrast.remove_css_class("high-contrast-root");
        }
        if let Some(st) = state_for_contrast.borrow_mut().as_mut() {
            st.high_contrast = btn.is_active();
        }
    });

    // Collapse split sidebar at narrow widths.
    let breakpoint = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
        adw::BreakpointConditionLengthType::MaxWidth,
        f64::from(NARROW_WIDTH_PX),
        adw::LengthUnit::Px,
    ));
    breakpoint.add_setter(&split_view, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(breakpoint);

    // Closing the window drops UI state and leaves any background daemon running.
    let state_for_close = Rc::clone(&window_state);
    let content_for_close = content_stack;
    window.connect_close_request(move |win| {
        state_for_close.borrow_mut().take();
        while let Some(child) = content_for_close.first_child() {
            content_for_close.remove(&child);
        }
        win.set_content(gtk::Widget::NONE);
        glib::Propagation::Proceed
    });

    window.present();
}

fn build_channels_page(state: &WindowState) -> gtk::ScrolledWindow {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    for ch in &state.channels {
        let subtitle = ch.state_caption();
        let row = adw::ActionRow::builder()
            .title(&ch.display_label)
            .subtitle(format!("{} — {subtitle}", ch.room_label))
            .build();
        let toggle = gtk::Switch::new();
        toggle.set_valign(gtk::Align::Center);
        toggle.set_active(ch.confirmed_state.unwrap_or(false));
        toggle.set_sensitive(!ch.stale);
        toggle.update_property(&[gtk::accessible::Property::Label(&ch.accessible_label())]);
        row.add_suffix(&toggle);
        row.set_activatable_widget(Some(&toggle));
        list.append(&row);
    }
    gtk::ScrolledWindow::builder().child(&list).build()
}

fn build_groups_page(state: &WindowState) -> gtk::ScrolledWindow {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    for group in &state.groups {
        let row = adw::ActionRow::builder()
            .title(&group.name)
            .subtitle(format!("{} channel(s) affected", group.affected_count()))
            .build();
        list.append(&row);
    }
    gtk::ScrolledWindow::builder().child(&list).build()
}

fn build_inspector_page(state: &WindowState) -> gtk::ScrolledWindow {
    let container = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let diag_list = gtk::ListBox::new();
    diag_list.add_css_class("boxed-list");
    for diag in &state.diagnostics {
        let row = adw::ActionRow::builder()
            .title(&diag.name)
            .subtitle(format!(
                "id={} vendor={} state={:?} verified={}/{}",
                diag.device_id,
                diag.masked_vendor_id,
                diag.state,
                diag.verified_switches,
                diag.total_channels
            ))
            .build();
        diag_list.append(&row);
    }
    let map_list = gtk::ListBox::new();
    map_list.add_css_class("boxed-list");
    for item in &state.inspector {
        let dp = item
            .lan_dp
            .map_or_else(|| "-".to_owned(), |d| d.to_string());
        let row = adw::ActionRow::builder()
            .title(&item.name)
            .subtitle(format!(
                "dp={dp} kind={:?} lan_verified={} cloud_verified={} writable={}",
                item.kind, item.lan_verified, item.cloud_verified, item.writable
            ))
            .build();
        map_list.append(&row);
    }
    container.append(&diag_list);
    container.append(&map_list);
    gtk::ScrolledWindow::builder().child(&container).build()
}

fn build_status_page(screen_state: ScreenState) -> adw::StatusPage {
    adw::StatusPage::builder()
        .title(screen_state.title())
        .description(screen_state.detail())
        .build()
}
