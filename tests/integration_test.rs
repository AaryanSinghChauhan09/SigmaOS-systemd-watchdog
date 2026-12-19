// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use systemd_watchdog::device_present;

#[test]
fn device_present_returns_bool_without_panicking() {
    // Arrange & Act
    let _present: bool = device_present();

    // Assert — query succeeds cleanly regardless of host hardware
}
