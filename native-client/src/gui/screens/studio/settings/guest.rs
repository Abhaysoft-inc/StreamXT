//! Settings → Guest: the room and the invite link.

use crate::gui::prelude::*;

impl App {
    pub(crate) fn guest_settings(&mut self, ui: &mut Ui) {
        let state = self.studio.as_ref().and_then(|s| s.guest.as_ref()).map(|g| g.state());
        label(ui, "Guest's name on screen");
        let placeholder =
            state.as_ref().and_then(|s| s.name.clone()).unwrap_or_else(|| "The name your guest types".into());
        text_field(ui, &mut self.settings.names[2], &placeholder, false, true);
        hint(ui, "Leave empty to use the name they type when joining.");
        ui.add_space(14.0);
        hint(ui, "Wear headphones, so your guest never hears themselves back.");
        ui.add_space(18.0);
        label(ui, "StreamXT server (connects you and your guest)");
        text_field(ui, &mut self.settings.signal_url, "http://localhost:3001", false, !self.room_open);
        ui.add_space(8.0);
        label(ui, "Web app (where invite links point)");
        text_field(ui, &mut self.settings.web_url, "http://localhost:3000", false, true);
        if self.room_open {
            hint(ui, "Close the guest room to change the server.");
        }
    }
}
