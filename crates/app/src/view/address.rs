use app_state::dashboard::shown_lan_address;
use app_state::paths::InterfaceAddress;
use gpui_kit::component::{ActiveTheme, h_flex};
use gpui_kit::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, Window, div, px};

use super::picker::{self, Picker, PickerItem};
use super::widgets::{CONTROL_HEIGHT, CONTROL_RADIUS, Recessed, copy_action_button};
use crate::assets::AppIcon;

pub const FIELD_GAP: f32 = 6.;

pub struct Ids {
    pub name: &'static str,
    pub field: &'static str,
    pub picker: &'static str,
    pub copy: &'static str,
}

pub fn address_field(
    ids: Ids,
    addresses: &[InterfaceAddress],
    picked: Option<&str>,
    width: f32,
    url: impl Fn(&InterfaceAddress) -> String,
    on_pick: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let (theme, name) = (cx.theme(), ids.name);
    let shown = shown_lan_address(addresses, picked).expect("the loopback address is always listed");
    let shown_url = url(shown);
    let field = if addresses.len() == 1 {
        h_flex()
            .id(ids.field)
            .h(px(CONTROL_HEIGHT))
            .px_2p5()
            .rounded(px(CONTROL_RADIUS))
            .recessed(theme)
            .child(div().flex_1().min_w_0().truncate().text_xs().font_family(theme.mono_font_family.clone()).child(shown_url.clone()))
            .into_any_element()
    } else {
        let label = shown_url.clone();
        Picker::new(ids.picker, move |open, cx| picker::field(name, AppIcon::Link, label, open, cx).into_any_element(), on_pick)
            .width(px(width))
            .selected(Some(shown.ip.to_string()))
            .items(addresses.iter().map(|address| PickerItem::new(address.ip.to_string()).label(url(address)).detail(address.name.clone())))
            .into_any_element()
    };
    let copy_name = SharedString::from(format!("复制{name}"));
    h_flex()
        .gap(px(FIELD_GAP))
        .child(div().w(px(width)).min_w_0().child(field))
        .child(copy_action_button(ids.copy, shown_url, cx).accessibility_label(copy_name.clone()).tooltip(copy_name))
        .into_any_element()
}
