//! Simplified Settings tab: appearance, rooms, groups, sharing, and advanced utilities.

use crate::gui_admin::build_advanced_group;
use crate::gui_backup::AuditRows;
use crate::gui_groups::build_groups_group;
use crate::gui_helpers::{UiCtx, page_container, plain_row, section_group};
use crate::gui_rooms::build_rooms_group;
use crate::gui_sharing::build_sharing_group;
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

pub fn build_settings_page(ctx: &UiCtx) -> (gtk::ScrolledWindow, AuditRows) {
    let (scroller, vbox) = page_container();

    let appearance = section_group("Appearance", None);

    let dark_row = plain_row("Dark theme", Some("Use dark colours across the app"));
    let dark_sw = gtk::Switch::new();
    dark_sw.set_active(*ctx.theme_dark.borrow());
    dark_sw.set_valign(gtk::Align::Center);
    let ctx_dark = ctx.clone();
    dark_sw.connect_state_set(move |_, active| {
        (ctx_dark.apply_theme)(active);
        gtk::glib::Propagation::Proceed
    });
    dark_row.add_suffix(&dark_sw);
    appearance.add(&dark_row);

    let contrast_row = plain_row(
        "High contrast",
        Some("Stronger outlines on buttons and preference rows"),
    );
    let contrast_sw = gtk::Switch::new();
    contrast_sw.set_active(*ctx.high_contrast.borrow());
    contrast_sw.set_valign(gtk::Align::Center);
    let ctx_contrast = ctx.clone();
    contrast_sw.connect_state_set(move |_, active| {
        (ctx_contrast.apply_contrast)(active);
        gtk::glib::Propagation::Proceed
    });
    contrast_row.add_suffix(&contrast_sw);
    appearance.add(&contrast_row);
    vbox.append(&appearance);

    vbox.append(&build_rooms_group(ctx));
    vbox.append(&build_groups_group(ctx));
    vbox.append(&build_sharing_group(ctx));
    let (advanced, audit) = build_advanced_group(ctx);
    vbox.append(&advanced);

    (scroller, audit)
}
