//! Room and favourite filters for existing Home switch tiles.

use crate::gui_helpers::{UiCtx, b, plain_row, s, section_group};
use crate::gui_switch_tile::{SwitchTile, build_switch_tile};
use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};

pub struct SwitchGrid {
    pub filters: gtk::ScrolledWindow,
    pub flow: gtk::FlowBox,
    pub empty: adw::PreferencesGroup,
    pub tiles: HashMap<String, Weak<SwitchTile>>,
}

struct ChannelFilter {
    room: Option<String>,
    favourite: bool,
}

impl ChannelFilter {
    fn matches(&self, filter: &str) -> bool {
        match filter {
            "fav" => self.favourite,
            "unassigned" => self.room.is_none(),
            _ => filter
                .strip_prefix("room:")
                .is_none_or(|room| self.room.as_deref() == Some(room)),
        }
    }
}

pub fn build_switch_grid(ctx: &UiCtx, switches: Vec<&Value>) -> SwitchGrid {
    let mut tiles = HashMap::new();
    let filter_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let mut filters: Vec<(String, String)> = vec![
        ("all".to_owned(), "All".to_owned()),
        ("fav".to_owned(), "Favourites".to_owned()),
    ];
    let mut seen_rooms = HashSet::new();
    for room in ctx.arr("rooms") {
        let rid = s(room, "id");
        if seen_rooms.insert(rid.clone()) {
            filters.push((format!("room:{rid}"), s(room, "name")));
        }
    }
    if switches
        .iter()
        .any(|c| c.get("room_id").is_none_or(Value::is_null))
    {
        filters.push(("unassigned".to_owned(), "Unassigned".to_owned()));
    }
    let mut active_filter = ctx.room_filter.borrow().clone();
    if !filters.iter().any(|(key, _)| key == &active_filter) {
        active_filter = "all".to_owned();
        *ctx.room_filter.borrow_mut() = active_filter.clone();
    }
    let flow = gtk::FlowBox::new();
    flow.set_selection_mode(gtk::SelectionMode::None);
    flow.set_homogeneous(true);
    flow.set_column_spacing(12);
    flow.set_row_spacing(12);
    flow.set_min_children_per_line(1);
    flow.set_max_children_per_line(3);
    let channel_filters = Rc::new(
        switches
            .iter()
            .map(|channel| ChannelFilter {
                room: channel["room_id"].as_str().map(str::to_owned),
                favourite: b(channel, "favourite"),
            })
            .collect::<Vec<_>>(),
    );
    for channel in switches {
        let (card, tile) = build_switch_tile(ctx, channel);
        tiles.insert(s(channel, "id"), tile);
        flow.insert(&card, -1);
    }
    let filter_for_flow = Rc::clone(&ctx.room_filter);
    let filters_for_flow = Rc::clone(&channel_filters);
    flow.set_filter_func(move |child| {
        usize::try_from(child.index())
            .ok()
            .and_then(|index| filters_for_flow.get(index))
            .is_some_and(|channel| channel.matches(&filter_for_flow.borrow()))
    });
    let no_matches = section_group("Switches", None);
    no_matches.add(&plain_row(
        "No switches in this view",
        Some("Star a switch to see it in Favourites, or assign rooms in Settings."),
    ));
    no_matches.set_visible(
        !channel_filters
            .iter()
            .any(|item| item.matches(&active_filter)),
    );

    let mut anchor_chip: Option<gtk::ToggleButton> = None;
    for (key, label) in &filters {
        let chip = gtk::ToggleButton::with_label(label);
        chip.add_css_class("pill");
        if let Some(anchor) = &anchor_chip {
            chip.set_group(Some(anchor));
        } else {
            anchor_chip = Some(chip.clone());
        }
        chip.set_active(active_filter == *key);
        let current = Rc::clone(&ctx.room_filter);
        let channels = Rc::clone(&channel_filters);
        let key = key.clone();
        let grid = flow.downgrade();
        let empty = no_matches.downgrade();
        let generation = ctx.generation;
        let current_generation = Rc::clone(&ctx.current_generation);
        chip.connect_toggled(move |btn| {
            if btn.is_active() && generation == current_generation.get() {
                *current.borrow_mut() = key.clone();
                if let Some(grid) = grid.upgrade() {
                    grid.invalidate_filter();
                }
                if let Some(empty) = empty.upgrade() {
                    empty.set_visible(!channels.iter().any(|item| item.matches(&key)));
                }
            }
        });
        filter_bar.append(&chip);
    }
    let chip_scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Automatic)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .child(&filter_bar)
        .build();
    SwitchGrid {
        filters: chip_scroll,
        flow,
        empty: no_matches,
        tiles,
    }
}
