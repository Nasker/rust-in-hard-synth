//! Pure navigation state for the physical OLED UI.
//!
//! This module owns cursor mathematics only: how rotation traverses parameter
//! groups and their variable-length pages, and how the two-level preset
//! browser moves.
//! Hardware gestures, rendering, snapshots and command emission stay in `ui.rs`.

use crate::control::presets::PresetCategory;

/// Number of parameters in each section/page. The values mirror `SECTIONS` in
/// `ui.rs`; keeping only lengths here lets host tests exercise the navigation
/// structure without depending on the renderer or HAL.
pub const SECTION_SHAPE: &[&[usize]] = &[
    &[4],    // PERF — preset/category-derived performance slots
    &[4, 4], // OSC
    &[4, 4], // FILT
    &[4, 4], // ENV
    &[4],    // LFO
    &[4, 4], // FX
    &[4, 2], // VOICE
    &[4, 1], // ARP
];

/// Carousel groups = parameter sections + one trailing virtual `SYS` group
/// that opens the system screen instead of a parameter page.
pub const GROUP_COUNT: usize = SECTION_SHAPE.len() + 1;

/// Index of the trailing virtual `SYS` group in the carousel.
pub const SYS_GROUP: usize = SECTION_SHAPE.len();

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ParamFocus {
    pub section: usize,
    pub page: usize,
    pub column: usize,
}

impl ParamFocus {
    pub const fn new() -> Self {
        Self {
            section: 0,
            page: 0,
            column: 0,
        }
    }

    fn section_flat_index(self) -> usize {
        SECTION_SHAPE[self.section][..self.page]
            .iter()
            .sum::<usize>()
            + self.column
    }

    fn moved_within_section(self, delta: i32) -> Self {
        let pages = SECTION_SHAPE[self.section];
        let total = pages.iter().sum::<usize>() as i32;
        let mut index =
            (self.section_flat_index() as i32 + delta).rem_euclid(total) as usize;
        for (page, &columns) in pages.iter().enumerate() {
            if index < columns {
                return Self {
                    section: self.section,
                    page,
                    column: index,
                };
            }
            index -= columns;
        }
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamLevel {
    /// Rich performance readout; first rotation reveals the group carousel.
    Home,
    /// Temporary section carousel; returns home after UI-defined idle timeout.
    Groups,
    /// Parameter cursor inside the selected section.
    Section,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamBack {
    ExitEdit,
    ExitSection,
    ExitGroups,
    OpenPresets,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamClick {
    /// Home -> carousel reveal.
    RevealGroups,
    /// Carousel -> parameter section.
    EnterSection,
    /// Carousel `SYS` card -> system screen.
    EnterSystem,
    /// Section -> value editing toggled.
    ToggleEdit,
}

/// Parameter mode has three levels: performance home, group selection, then
/// parameters inside that group. `editing` locks rotation to the value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ParamNavigation {
    pub focus: ParamFocus,
    pub level: ParamLevel,
    pub editing: bool,
    /// UI tick when the carousel was last shown/moved. The caller supplies the
    /// clock and timeout so this policy remains platform-independent.
    pub groups_activity_frame: u32,
}

impl ParamNavigation {
    pub const fn new() -> Self {
        Self {
            focus: ParamFocus::new(),
            level: ParamLevel::Home,
            editing: false,
            groups_activity_frame: 0,
        }
    }

    pub fn in_section(&self) -> bool {
        self.level == ParamLevel::Section
    }

    pub fn show_groups(&mut self, frame: u32) {
        self.level = ParamLevel::Groups;
        self.editing = false;
        self.groups_activity_frame = frame;
    }

    /// Returns true when the carousel timed out and was dismissed to Home.
    pub fn expire_groups(&mut self, frame: u32, timeout_frames: u32) -> bool {
        if self.level == ParamLevel::Groups
            && frame.wrapping_sub(self.groups_activity_frame) >= timeout_frames
        {
            self.level = ParamLevel::Home;
            return true;
        }
        false
    }

    pub fn rotate(&mut self, delta: i32, frame: u32) {
        match self.level {
            ParamLevel::Home => self.show_groups(frame),
            ParamLevel::Groups => {
                self.focus.section = wrap_index(self.focus.section, delta, GROUP_COUNT);
                self.focus.page = 0;
                self.focus.column = 0;
                self.groups_activity_frame = frame;
            }
            ParamLevel::Section if !self.editing => {
                self.focus = self.focus.moved_within_section(delta);
            }
            ParamLevel::Section => {}
        }
    }

    /// Click reveals/enters the highlighted group or toggles value editing.
    pub fn click(&mut self, frame: u32) -> ParamClick {
        match self.level {
            ParamLevel::Home => {
                self.show_groups(frame);
                ParamClick::RevealGroups
            }
            ParamLevel::Groups => {
                self.editing = false;
                if self.focus.section == SYS_GROUP {
                    ParamClick::EnterSystem
                } else {
                    self.level = ParamLevel::Section;
                    self.focus.page = 0;
                    self.focus.column = 0;
                    ParamClick::EnterSection
                }
            }
            ParamLevel::Section => {
                self.editing = !self.editing;
                ParamClick::ToggleEdit
            }
        }
    }

    /// Double-click backs out one parameter level. From Home it reports that
    /// the preset browser should open instead.
    pub fn back(&mut self, frame: u32) -> ParamBack {
        match self.level {
            ParamLevel::Section if self.editing => {
                self.editing = false;
                ParamBack::ExitEdit
            }
            ParamLevel::Section => {
                self.show_groups(frame);
                ParamBack::ExitSection
            }
            ParamLevel::Groups => {
                self.level = ParamLevel::Home;
                ParamBack::ExitGroups
            }
            ParamLevel::Home => ParamBack::OpenPresets,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresetLevel {
    Category { selected: usize },
    Items { category: usize, selected: usize },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PresetNavigation {
    pub level: PresetLevel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresetClick {
    EnterCategory,
    Load(u8),
}

impl PresetNavigation {
    /// Open the browser on the category containing the current preset.
    pub fn open(current_preset: Option<usize>, categories: &[PresetCategory]) -> Self {
        let selected = current_preset
            .and_then(|idx| {
                categories
                    .iter()
                    .position(|cat| cat.preset_indices.contains(&idx))
            })
            .unwrap_or(0)
            .min(categories.len().saturating_sub(1));
        Self {
            level: PresetLevel::Category { selected },
        }
    }

    pub fn rotate(&mut self, delta: i32, categories: &[PresetCategory]) {
        match &mut self.level {
            PresetLevel::Category { selected } => {
                *selected = wrap_index(*selected, delta, categories.len());
            }
            PresetLevel::Items { category, selected } => {
                let count = categories
                    .get(*category)
                    .map_or(0, |cat| cat.preset_indices.len());
                *selected = wrap_index(*selected, delta, count);
            }
        }
    }

    /// Click enters a category or loads the highlighted preset.
    pub fn click(&mut self, categories: &[PresetCategory], current: Option<usize>) -> PresetClick {
        match self.level {
            PresetLevel::Category { selected } => {
                let category = selected.min(categories.len().saturating_sub(1));
                let selected = current
                    .and_then(|idx| {
                        categories[category]
                            .preset_indices
                            .iter()
                            .position(|&p| p == idx)
                    })
                    .unwrap_or(0);
                self.level = PresetLevel::Items { category, selected };
                PresetClick::EnterCategory
            }
            PresetLevel::Items { category, selected } => {
                let preset = categories[category].preset_indices[selected] as u8;
                PresetClick::Load(preset)
            }
        }
    }

    /// Double-click backs out one level. Returns false when the browser closes.
    pub fn back(&mut self) -> bool {
        match self.level {
            PresetLevel::Items { category, .. } => {
                self.level = PresetLevel::Category { selected: category };
                true
            }
            PresetLevel::Category { .. } => false,
        }
    }
}

// ---------------------------------------------------------------------------
// System screen — infrequent device settings reached from the `SYS` card.
// ---------------------------------------------------------------------------

use crate::usb_role::UsbRole;

/// Rows on the system screen. Kept small on purpose: settings that reboot or
/// reconfigure hardware live here, never in the parameter sections.
pub const SYSTEM_ITEMS: usize = 1; // USB ROLE

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SystemStep {
    /// Highlighting a system row.
    Browse,
    /// Choosing a USB role; `selection` starts on the current role.
    PickUsbRole { selection: UsbRole },
}

/// Outcome of a click inside the system screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SystemClick {
    /// Opened the USB-role picker.
    PickUsbRole,
    /// Confirmed a role choice (may equal the current role).
    ApplyUsbRole(UsbRole),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SystemNavigation {
    pub item: usize,
    pub step: SystemStep,
}

impl SystemNavigation {
    pub const fn new() -> Self {
        Self {
            item: 0,
            step: SystemStep::Browse,
        }
    }

    pub fn rotate(&mut self, delta: i32) {
        match &mut self.step {
            SystemStep::Browse => self.item = wrap_index(self.item, delta, SYSTEM_ITEMS),
            SystemStep::PickUsbRole { selection } => {
                let next = (*selection as u8 as i32 + delta).rem_euclid(2);
                *selection = UsbRole::from_u8(next as u8);
            }
        }
    }

    pub fn click(&mut self, current: UsbRole) -> Option<SystemClick> {
        match self.step {
            SystemStep::Browse if self.item == 0 => {
                self.step = SystemStep::PickUsbRole { selection: current };
                Some(SystemClick::PickUsbRole)
            }
            SystemStep::PickUsbRole { selection } => {
                self.step = SystemStep::Browse;
                Some(SystemClick::ApplyUsbRole(selection))
            }
            _ => None,
        }
    }

    /// Double-click: leaves the picker without applying, or reports the
    /// screen should close when already browsing.
    pub fn back(&mut self) -> bool {
        if let SystemStep::PickUsbRole { .. } = self.step {
            self.step = SystemStep::Browse;
            true
        } else {
            false
        }
    }
}

fn wrap_index(current: usize, delta: i32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current as i32 + delta).rem_euclid(count as i32) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn categories() -> Vec<PresetCategory> {
        vec![
            PresetCategory {
                name: "Bass".into(),
                preset_indices: vec![0, 3, 8],
            },
            PresetCategory {
                name: "Lead".into(),
                preset_indices: vec![1, 4],
            },
        ]
    }

    #[test]
    fn first_detent_reveals_groups_and_following_detents_move() {
        let mut nav = ParamNavigation::new();
        nav.rotate(1, 0);
        assert_eq!(nav.level, ParamLevel::Groups);
        assert_eq!(nav.focus.section, 0);
        nav.rotate(1, 1);
        assert_eq!(nav.focus.section, 1);
        nav.rotate(-1, 2);
        assert_eq!(nav.focus.section, 0);
        nav.rotate(-1, 3);
        assert_eq!(nav.focus.section, GROUP_COUNT - 1);
    }

    #[test]
    fn section_entry_constrains_rotation_to_its_variable_length_pages() {
        let mut nav = ParamNavigation::new();
        nav.rotate(1, 0);
        nav.rotate(1, 1);
        nav.click(2);
        assert_eq!(nav.level, ParamLevel::Section);
        nav.rotate(4, 3);
        assert_eq!(
            nav.focus,
            ParamFocus {
                section: 1,
                page: 1,
                column: 0
            }
        );
        nav.rotate(4, 4);
        assert_eq!(nav.focus.page, 0);
        assert_eq!(nav.focus.column, 0);
        assert_eq!(nav.back(5), ParamBack::ExitSection);
        assert_eq!(nav.level, ParamLevel::Groups);
        assert_eq!(nav.back(6), ParamBack::ExitGroups);
        assert_eq!(nav.level, ParamLevel::Home);
        assert_eq!(nav.back(7), ParamBack::OpenPresets);
    }

    #[test]
    fn group_carousel_expires_back_to_home() {
        let mut nav = ParamNavigation::new();
        nav.rotate(1, 10);
        assert!(!nav.expire_groups(20, 125));
        assert!(nav.expire_groups(135, 125));
        assert_eq!(nav.level, ParamLevel::Home);
    }

    #[test]
    fn parameter_editing_locks_rotation_to_the_value() {
        let mut nav = ParamNavigation::new();
        nav.click(0);
        nav.click(1);
        nav.click(2);
        nav.rotate(3, 3);
        assert_eq!(nav.focus, ParamFocus::new());
        assert_eq!(nav.back(4), ParamBack::ExitEdit);
        nav.rotate(1, 5);
        assert_eq!(nav.focus.column, 1);
    }

    #[test]
    fn carousel_includes_trailing_sys_group_and_system_picker() {
        let mut nav = ParamNavigation::new();
        nav.rotate(1, 0);
        nav.rotate(-1, 1);
        assert_eq!(nav.focus.section, SYS_GROUP);
        assert_eq!(nav.click(2), ParamClick::EnterSystem);

        let mut sys = SystemNavigation::new();
        assert_eq!(sys.click(UsbRole::Host), Some(SystemClick::PickUsbRole));
        sys.rotate(1);
        assert_eq!(
            sys.click(UsbRole::Host),
            Some(SystemClick::ApplyUsbRole(UsbRole::Device))
        );
        // Cancel path: double-click leaves the picker without applying.
        sys.click(UsbRole::Host);
        assert!(sys.back());
        assert_eq!(sys.step, SystemStep::Browse);
        assert!(!sys.back());
    }

    #[test]
    fn preset_browser_opens_on_current_category_and_navigates_hierarchy() {
        let cats = categories();
        let mut nav = PresetNavigation::open(Some(4), &cats);
        assert_eq!(nav.level, PresetLevel::Category { selected: 1 });
        assert_eq!(nav.click(&cats, Some(4)), PresetClick::EnterCategory);
        assert_eq!(
            nav.level,
            PresetLevel::Items {
                category: 1,
                selected: 1
            }
        );
        nav.rotate(1, &cats);
        assert_eq!(
            nav.level,
            PresetLevel::Items {
                category: 1,
                selected: 0
            }
        );
        assert_eq!(nav.click(&cats, Some(4)), PresetClick::Load(1));
        assert!(nav.back());
        assert_eq!(nav.level, PresetLevel::Category { selected: 1 });
        assert!(!nav.back());
    }

    #[test]
    fn preset_rotation_wraps_within_category_items() {
        let cats = categories();
        let mut nav = PresetNavigation {
            level: PresetLevel::Items {
                category: 0,
                selected: 2,
            },
        };
        nav.rotate(1, &cats);
        assert_eq!(
            nav.level,
            PresetLevel::Items {
                category: 0,
                selected: 0
            }
        );
        nav.rotate(-1, &cats);
        assert_eq!(
            nav.level,
            PresetLevel::Items {
                category: 0,
                selected: 2
            }
        );
    }
}
