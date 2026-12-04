use serde::{Deserialize, Serialize};

pub const MIN_DIALOG_WIDTH: f32 = 260.0;
pub const MIN_HISTORY_WIDTH: f32 = 380.0;
pub const MIN_INFO_WIDTH: f32 = 292.0;
pub const PREFERENCES_KEY: &str = "telegram-layout-preferences";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    Small,
    Medium,
    Big,
}

impl Columns {
    pub fn for_width(width: f32, info_open: bool, info_width: f32) -> Self {
        let two_columns = MIN_DIALOG_WIDTH + MIN_HISTORY_WIDTH;
        let three_columns = two_columns + info_width.max(MIN_INFO_WIDTH);

        if width < two_columns {
            Self::Small
        } else if info_open && width >= three_columns {
            Self::Big
        } else {
            Self::Medium
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub info_open: bool,
}
