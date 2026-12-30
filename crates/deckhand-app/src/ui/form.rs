//! Labelled controls, one under another, for the tabs and the dialogs. Every
//! control gets the name a screen reader says.

use crate::acc;
use quiet_list::QuietList;
use wxdragon::prelude::*;

pub struct Form {
    pub panel: Panel,
    pub sizer: BoxSizer,
}

impl Form {
    pub fn new(parent: &dyn WxWidget) -> Self {
        let panel = Panel::builder(parent).build();
        let sizer = BoxSizer::builder(Orientation::Vertical).build();
        panel.set_sizer(sizer, true);
        Self { panel, sizer }
    }

    pub fn label(&self, text: &str) {
        let label = StaticText::builder(&self.panel).with_label(text).build();
        self.sizer
            .add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, 6);
    }

    fn add(&self, control: &impl WxWidget, name: &str) {
        acc::name(control, name);
        self.sizer.add(control, 0, SizerFlag::Expand | SizerFlag::All, 6);
    }

    /// A list, which takes `share` of the spare height.
    pub fn list<K: Clone + Eq + std::hash::Hash + 'static>(
        &self,
        name: &str,
        share: i32,
    ) -> QuietList<K> {
        self.label(name);
        let list = QuietList::new(&self.panel, name);
        self.sizer
            .add(&list, share, SizerFlag::Expand | SizerFlag::All, 6);
        list
    }

    pub fn text(&self, name: &str, value: &str, style: TextCtrlStyle) -> TextCtrl {
        self.label(name);
        let text = TextCtrl::builder(&self.panel)
            .with_value(value)
            .with_style(style)
            .with_size(Size::new(360, -1))
            .build();
        // Read-only fields are otherwise left out when tabbing.
        text.enable_focus_from_keyboard();
        self.add(&text, name);
        text
    }

    pub fn choice(&self, name: &str, choices: &[&str], selected: usize) -> Choice {
        self.label(name);
        let choice = Choice::builder(&self.panel)
            .with_choices(choices.iter().map(|choice| choice.to_string()).collect())
            .with_selection(Some(selected as u32))
            .build();
        self.add(&choice, name);
        choice
    }

    /// A combo box that can be typed in, for a model's name.
    pub fn combo(&self, name: &str, value: &str) -> ComboBox {
        self.label(name);
        let combo = ComboBox::builder(&self.panel).with_value(value).build();
        self.add(&combo, name);
        combo
    }

    pub fn spin(&self, name: &str, (min, max): (i32, i32), value: i32) -> SpinCtrl {
        self.label(name);
        let spin = SpinCtrl::builder(&self.panel)
            .with_range(min, max)
            .with_initial_value(value)
            .build();
        self.add(&spin, name);
        spin
    }

    pub fn slider(&self, name: &str, value: u32) -> Slider {
        self.label(name);
        let slider = Slider::builder(&self.panel)
            .with_min_value(0)
            .with_max_value(100)
            .with_value(value as i32)
            .build();
        self.add(&slider, name);
        slider
    }

    pub fn check(&self, label: &str, on: bool) -> CheckBox {
        let check = CheckBox::builder(&self.panel).with_label(label).build();
        check.set_value(on);
        self.sizer.add(&check, 0, SizerFlag::All, 6);
        check
    }

    /// Buttons side by side.
    pub fn buttons<const N: usize>(&self, labels: [&str; N]) -> [Button; N] {
        let row = BoxSizer::builder(Orientation::Horizontal).build();
        let buttons = labels.map(|label| {
            let button = Button::builder(&self.panel).with_label(label).build();
            row.add(&button, 0, SizerFlag::All, 6);
            button
        });
        self.sizer.add_sizer(&row, 0, SizerFlag::Left, 0);
        buttons
    }
}
