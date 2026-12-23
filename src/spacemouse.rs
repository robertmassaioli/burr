use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const AXIS_REPORT_LIFETIME: Duration = Duration::from_millis(150);

#[derive(Default)]
struct AxisReport {
    values: [i16; 3],
    received_at: Option<Instant>,
}

impl AxisReport {
    fn current(&self) -> [i16; 3] {
        if self
            .received_at
            .is_some_and(|received_at| received_at.elapsed() < AXIS_REPORT_LIFETIME)
        {
            self.values
        } else {
            [0; 3]
        }
    }
}

#[derive(Default)]
pub(crate) struct SpaceMouse {
    translation: AxisReport,
    rotation: AxisReport,
}

#[derive(Default, Serialize)]
pub(crate) struct SpaceMouseState {
    connected: bool,
    translation: [i16; 3],
    rotation: [i16; 3],
}

impl SpaceMouse {
    pub(crate) fn start() -> Arc<Mutex<Self>> {
        let state = Arc::new(Mutex::new(Self::default()));
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let capture_state = Arc::clone(&state);
            let _ = std::thread::Builder::new()
                .name("burr-spacemouse".into())
                .spawn(move || capture::run(&capture_state));
        }
        state
    }

    pub(crate) fn snapshot(&self) -> SpaceMouseState {
        SpaceMouseState {
            connected: self.translation.received_at.is_some() || self.rotation.received_at.is_some(),
            translation: self.translation.current(),
            rotation: self.rotation.current(),
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod capture {
    use super::{AxisReport, Duration, Instant, Mutex, SpaceMouse};
    use hidapi::{HidApi, HidDevice};
    use std::thread;

    pub(super) fn run(state: &Mutex<SpaceMouse>) {
        loop {
            if let Ok(api) = HidApi::new() {
                if let Some(device) = open_device(&api) {
                    read_device(&device, state);
                }
            }
            thread::sleep(Duration::from_secs(1));
        }
    }

    fn open_device(api: &HidApi) -> Option<HidDevice> {
        let mut candidates = api
            .device_list()
            .filter(|device| {
                matches!(device.vendor_id(), 0x256f | 0x046d)
                    && (device.usage_page(), device.usage()) == (0x01, 0x08)
            })
            .collect::<Vec<_>>();
        // An unplugged SpaceMouse can leave an idle USB receiver enumerated.
        candidates.sort_by_key(|device| matches!(device.product_id(), 0xc62f | 0xc632 | 0xc652));
        candidates
            .into_iter()
            .find_map(|device| device.open_device(api).ok())
    }

    fn read_device(device: &HidDevice, state: &Mutex<SpaceMouse>) {
        let mut report = [0; 64];
        while let Ok(length) = device.read_timeout(&mut report, 100) {
            if length == 0 {
                continue;
            }
            let Ok(mut state) = state.lock() else {
                return;
            };
            record_report(&mut state, &report[..length]);
        }
        if let Ok(mut state) = state.lock() {
            *state = SpaceMouse::default();
        }
    }

    fn record_report(state: &mut SpaceMouse, report: &[u8]) {
        // The first six bytes after the ID are three signed little-endian axes.
        // Wireless models may put the three rotation axes after translation in report 1.
        // https://github.com/swperb/anvilcad/blob/main/docs/3D_MOUSE.md#reports
        match report {
            [1, x0, x1, y0, y1, z0, z1, remaining @ ..] => {
                state.translation = axes(*x0, *x1, *y0, *y1, *z0, *z1);
                if let [x0, x1, y0, y1, z0, z1, ..] = remaining {
                    state.rotation = axes(*x0, *x1, *y0, *y1, *z0, *z1);
                }
            }
            [2, x0, x1, y0, y1, z0, z1, ..] => {
                state.rotation = axes(*x0, *x1, *y0, *y1, *z0, *z1);
            }
            _ => {}
        }
    }

    fn axes(x0: u8, x1: u8, y0: u8, y1: u8, z0: u8, z1: u8) -> AxisReport {
        AxisReport {
            values: [
                i16::from_le_bytes([x0, x1]),
                i16::from_le_bytes([y0, y1]),
                i16::from_le_bytes([z0, z1]),
            ],
            received_at: Some(Instant::now()),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn space_mouse_accepts_split_and_combined_motion_reports() {
            let mut state = SpaceMouse::default();
            record_report(&mut state, &[3, 1, 0, 0, 0, 0, 0]);
            record_report(&mut state, &[1, 1, 0]);
            assert!(!state.snapshot().connected);

            record_report(&mut state, &[1, 0, 1, 255, 255, 0, 0]);
            record_report(&mut state, &[2, 12, 0, 0, 0, 212, 254]);
            assert!(state.snapshot().connected);
            assert_eq!(state.snapshot().translation, [256, -1, 0]);
            assert_eq!(state.snapshot().rotation, [12, 0, -300]);

            record_report(&mut state, &[1, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0, 0]);
            assert_eq!(state.snapshot().translation, [0, 0, 0]);
            assert_eq!(state.snapshot().rotation, [-1, 0, 0]);

            state.rotation.received_at = Some(Instant::now() - Duration::from_secs(1));
            assert_eq!(state.snapshot().rotation, [0; 3]);
            assert!(state.snapshot().connected);
        }
    }
}
