use gpui_kit::component::Theme;
use gpui_kit::{BoxShadow, CursorStyle, FontWeight, Hsla, px, rgb};

const NONE: Paint = Paint(0x000000, 0.);

#[derive(Clone, Copy)]
struct Paint(u32, f32);

#[derive(Clone, Copy)]
pub struct Tones {
    light: Paint,
    dark: Paint,
}

impl Tones {
    pub fn of(&self, theme: &Theme) -> Hsla {
        let Paint(color, alpha) = if theme.is_dark() { self.dark } else { self.light };
        Hsla::from(rgb(color)).opacity(alpha)
    }
}

pub struct Surface {
    pub rest: Tones,
    pub hover: Tones,
    pub press: Tones,
    pub edge: Tones,
    pub edge_hover: Tones,
    shadow: (f32, f32),
}

impl Surface {
    pub fn shadow(&self, theme: &Theme) -> Vec<BoxShadow> {
        let strength = if theme.is_dark() { self.shadow.1 } else { self.shadow.0 };
        if strength == 0. {
            return Vec::new();
        }
        vec![BoxShadow::new(px(0.), px(1.), gpui_kit::black().opacity(strength)).blur_radius(px(2.))]
    }
}

pub struct MenuRow {
    pub height: f32,
    pub pad: f32,
    pub text: f32,
    pub line_height: Option<f32>,
    pub weight: FontWeight,
    pub picked_weight: FontWeight,
    pub filled_highlight: bool,
}

pub struct ListRow {
    pub inset: f32,
    pub radius: f32,
    pub edge_bars: bool,
}

pub struct Look {
    pub card_radius: f32,
    pub popover_radius: f32,
    pub tile_radius: f32,
    pub plate_radius: f32,
    pub control_radius: f32,
    pub chip_radius: f32,
    pub control_height: f32,
    pub compact_height: f32,
    pub button_text: Option<f32>,
    pub input_text: Option<f32>,
    pub toolbar_trigger_text: f32,
    pub trigger_weight: FontWeight,
    pub control_cursor: CursorStyle,
    pub open_ring: bool,
    pub round_search: bool,
    pub input_well: bool,
    pub value_well: bool,
    pub raised: Surface,
    pub field: Surface,
    pub disabled: Option<Tones>,
    pub input_edge: Tones,
    pub menu: MenuRow,
    pub list: ListRow,
}

const WINDOWS_RAISED: Surface = Surface {
    rest: Tones { light: Paint(0xffffff, 1.), dark: Paint(0x303236, 1.) },
    hover: Tones { light: Paint(0xf3f4f5, 1.), dark: Paint(0x393b3f, 1.) },
    press: Tones { light: Paint(0xe9eaec, 1.), dark: Paint(0x3f4146, 1.) },
    edge: Tones { light: Paint(0xdcdee1, 1.), dark: Paint(0xffffff, 0.11) },
    edge_hover: Tones { light: Paint(0xc4c7cb, 1.), dark: Paint(0xffffff, 0.2) },
    shadow: (0.05, 0.22),
};

const WINDOWS: Look = Look {
    card_radius: 8.,
    popover_radius: 8.,
    tile_radius: 6.,
    plate_radius: 4.,
    control_radius: 4.,
    chip_radius: 4.,
    control_height: 30.,
    compact_height: 26.,
    button_text: None,
    input_text: None,
    toolbar_trigger_text: 12.,
    trigger_weight: FontWeight::MEDIUM,
    control_cursor: CursorStyle::PointingHand,
    open_ring: true,
    round_search: false,
    input_well: true,
    value_well: true,
    raised: WINDOWS_RAISED,
    field: Surface {
        rest: Tones { light: Paint(0xf1f2f3, 1.), ..WINDOWS_RAISED.rest },
        hover: Tones { light: Paint(0xe7e8ea, 1.), ..WINDOWS_RAISED.hover },
        edge: Tones { light: NONE, ..WINDOWS_RAISED.edge },
        edge_hover: Tones { light: NONE, ..WINDOWS_RAISED.edge_hover },
        shadow: (0., 0.22),
        ..WINDOWS_RAISED
    },
    disabled: None,
    input_edge: Tones { light: Paint(0xd5d7db, 1.), dark: Paint(0xffffff, 0.2) },
    menu: MenuRow { height: 36., pad: 7., text: 14., line_height: None, weight: FontWeight::MEDIUM, picked_weight: FontWeight::SEMIBOLD, filled_highlight: false },
    list: ListRow { inset: 0., radius: 0., edge_bars: true },
};

const MAC_RAISED: Surface = Surface {
    rest: Tones { light: Paint(0x1a2540, 0.07), dark: Paint(0xffffff, 0.09) },
    hover: Tones { light: Paint(0x1a2540, 0.10), dark: Paint(0xffffff, 0.12) },
    press: Tones { light: Paint(0x1a2540, 0.16), dark: Paint(0xffffff, 0.18) },
    edge: Tones { light: NONE, dark: NONE },
    edge_hover: Tones { light: NONE, dark: NONE },
    shadow: (0., 0.),
};

const MAC: Look = Look {
    card_radius: 14.,
    popover_radius: 12.,
    tile_radius: 9.,
    plate_radius: 7.,
    control_radius: 6.,
    chip_radius: 5.,
    control_height: 24.,
    compact_height: 22.,
    button_text: Some(13.),
    input_text: Some(13.),
    toolbar_trigger_text: 13.,
    trigger_weight: FontWeight::NORMAL,
    control_cursor: CursorStyle::Arrow,
    open_ring: false,
    round_search: true,
    input_well: false,
    value_well: false,
    raised: MAC_RAISED,
    field: MAC_RAISED,
    disabled: Some(Tones { light: Paint(0x1a2540, 0.035), dark: Paint(0xffffff, 0.045) }),
    input_edge: Tones { light: Paint(0x1a2540, 0.13), dark: Paint(0xffffff, 0.12) },
    menu: MenuRow { height: 24., pad: 3., text: 13., line_height: Some(18.), weight: FontWeight::NORMAL, picked_weight: FontWeight::NORMAL, filled_highlight: true },
    list: ListRow { inset: 6., radius: 6., edge_bars: false },
};

pub const LOOK: Look = if cfg!(windows) { WINDOWS } else { MAC };
