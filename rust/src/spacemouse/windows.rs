//! Read the Generic Desktop / Multi-axis Controller HID collection through
//! Windows Raw Input. A message-only window keeps this independent of winit's
//! mouse/keyboard registrations and also accepts devices connected after launch.
use eframe::egui;
use std::{
    collections::HashMap,
    mem::size_of,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Foundation::HWND,
        System::Threading::GetCurrentProcessId,
        UI::{Input::*, WindowsAndMessaging::*},
    },
    w,
};

const STALE: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Motion {
    axes: [f32; 6],
    updated: [Option<Instant>; 2],
}

impl Motion {
    fn report(&mut self, report: &[u8], now: Instant) -> bool {
        let Some(&kind) = report.first() else {
            return false;
        };
        let group = match kind {
            1 => 0,
            2 => 1,
            _ => return false, // Buttons and vendor reports are not motion.
        };
        if report.len() < 7 {
            return false;
        }
        let groups = if kind == 1 && report.len() >= 13 {
            2
        } else {
            1
        };
        for index in 0..groups * 3 {
            let offset = 1 + index * 2;
            let value = i16::from_le_bytes([report[offset], report[offset + 1]]) as f32;
            // Ignore a small amount of sensor noise around the neutral position.
            self.axes[group * 3 + index] = if value.abs() <= 3. { 0. } else { value };
        }
        self.updated[group] = Some(now);
        if groups == 2 {
            self.updated[1] = Some(now);
        }
        true
    }

    fn sample(&mut self, now: Instant, elapsed: Duration) -> [f32; 6] {
        for group in 0..2 {
            if self.updated[group].is_none_or(|time| now.duration_since(time) >= STALE) {
                self.axes[group * 3..group * 3 + 3].fill(0.);
            }
        }
        // Match the macOS navigation gains at 125 reports/sec, independent of
        // device report rate and UI frame rate. Never catch up a long UI stall.
        let scale = elapsed.min(Duration::from_millis(50)).as_secs_f32() * 125.;
        self.axes.map(|value| value * scale)
    }
}

#[derive(Default)]
struct Input {
    active: bool,
    device: usize,
    motion: Motion,
}

fn foreground() -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == unsafe { GetCurrentProcessId() }
}

pub(crate) struct SpaceMouse {
    window: usize,
    worker: Option<JoinHandle<()>>,
    input: Arc<Mutex<Input>>,
    context: egui::Context,
    last_poll: Instant,
}

impl SpaceMouse {
    pub(crate) fn open(context: egui::Context) -> Option<Self> {
        let input = Arc::new(Mutex::new(Input::default()));
        let (sender, receiver) = mpsc::sync_channel(1);
        let shared = input.clone();
        let repaint = context.clone();
        let worker = thread::Builder::new()
            .name("spacemouse".into())
            .spawn(move || {
                // STATIC is a system window class; no registered class or subclass
                // callback can outlive this thread. The window is never visible.
                let window = unsafe {
                    CreateWindowExW(
                        0,
                        w!("STATIC"),
                        w!("Beaver3D SpaceMouse"),
                        0,
                        0,
                        0,
                        0,
                        0,
                        HWND_MESSAGE,
                        null_mut(),
                        null_mut(),
                        null(),
                    )
                };
                if window.is_null() {
                    let _ = sender.send(0);
                    return;
                }
                let mut device = RAWINPUTDEVICE {
                    usUsagePage: 1,
                    usUsage: 8,
                    dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
                    hwndTarget: window,
                };
                if unsafe {
                    RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32)
                } == 0
                {
                    let _ = sender.send(0);
                    unsafe { DestroyWindow(window) };
                    return;
                }
                let _ = sender.send(window as usize);
                let mut known = HashMap::new();
                let mut message = MSG::default();
                while unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } > 0 {
                    match message.message {
                        WM_CLOSE => break,
                        WM_INPUT => {
                            read_input(message.lParam as _, &shared, &repaint, &mut known);
                            // Windows requires default processing to clean up the
                            // foreground raw-input payload, after it has been read.
                            unsafe {
                                DefWindowProcW(window, WM_INPUT, message.wParam, message.lParam)
                            };
                        }
                        WM_INPUT_DEVICE_CHANGE => {
                            let id = message.lParam as usize;
                            known.remove(&id);
                            if message.wParam == GIDC_REMOVAL as usize {
                                let mut input = shared.lock().unwrap();
                                if input.device == id {
                                    input.motion = Motion::default();
                                }
                            }
                        }
                        _ => {
                            unsafe { DispatchMessageW(&message) };
                        }
                    }
                }
                device.dwFlags = RIDEV_REMOVE;
                device.hwndTarget = null_mut();
                unsafe {
                    RegisterRawInputDevices(&device, 1, size_of::<RAWINPUTDEVICE>() as u32);
                    DestroyWindow(window);
                }
            })
            .ok()?;
        let window = receiver.recv().unwrap_or(0);
        if window == 0 {
            let _ = worker.join();
            return None;
        }
        Some(Self {
            window,
            worker: Some(worker),
            input,
            context,
            last_poll: Instant::now(),
        })
    }

    pub(crate) fn poll(&mut self, active: bool) -> (bool, [f32; 6]) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_poll);
        self.last_poll = now;
        let mut input = self.input.lock().unwrap();
        let active = active && foreground();
        if active != input.active || !active {
            input.active = active;
            input.motion = Motion::default();
            return (false, [0.; 6]);
        }
        let axes = input.motion.sample(now, elapsed);
        if axes != [0.; 6] {
            self.context.request_repaint_after(Duration::from_millis(8));
        }
        (false, axes)
    }
}

impl Drop for SpaceMouse {
    fn drop(&mut self) {
        unsafe { PostMessageW(self.window as HWND, WM_CLOSE, 0, 0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn supported(device: windows_sys::Win32::Foundation::HANDLE) -> bool {
    let mut info = RID_DEVICE_INFO {
        cbSize: size_of::<RID_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    let mut bytes = info.cbSize;
    if unsafe {
        GetRawInputDeviceInfoW(
            device,
            RIDI_DEVICEINFO,
            (&mut info as *mut RID_DEVICE_INFO).cast(),
            &mut bytes,
        )
    } == u32::MAX
        || info.dwType != RIM_TYPEHID
    {
        return false;
    }
    let hid = unsafe { info.Anonymous.hid };
    matches!(hid.dwVendorId, 0x046d | 0x256f) && hid.usUsagePage == 1 && hid.usUsage == 8
}

fn read_input(
    handle: HRAWINPUT,
    shared: &Mutex<Input>,
    context: &egui::Context,
    known: &mut HashMap<usize, bool>,
) {
    let mut bytes = 0;
    let header_size = size_of::<RAWINPUTHEADER>() as u32;
    if unsafe { GetRawInputData(handle, RID_INPUT, null_mut(), &mut bytes, header_size) } != 0
        || bytes < header_size + 8
        || bytes > 65536
    {
        return;
    }
    // RAWINPUT must be aligned; a byte Vec is not guaranteed to be aligned.
    let mut storage = vec![0usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let capacity = bytes;
    let copied = unsafe {
        GetRawInputData(
            handle,
            RID_INPUT,
            storage.as_mut_ptr().cast(),
            &mut bytes,
            header_size,
        )
    };
    if copied == u32::MAX || copied < header_size + 8 || copied > capacity {
        return;
    }
    let header = unsafe { &*storage.as_ptr().cast::<RAWINPUTHEADER>() };
    let device = header.hDevice as usize;
    if header.dwType != RIM_TYPEHID
        || !*known
            .entry(device)
            .or_insert_with(|| supported(header.hDevice))
    {
        return;
    }
    let payload = unsafe {
        std::slice::from_raw_parts(
            storage.as_ptr().cast::<u8>().add(header_size as usize),
            copied as usize - header_size as usize,
        )
    };
    let reports = hid_reports(payload);
    let mut input = shared.lock().unwrap();
    if !foreground() || !input.active {
        input.motion = Motion::default();
        return;
    }
    if input.device != device {
        input.device = device;
        input.motion = Motion::default();
    }
    let now = Instant::now();
    let mut changed = false;
    for report in reports {
        changed |= input.motion.report(report, now);
    }
    drop(input);
    if changed {
        context.request_repaint();
    }
}

fn hid_reports(payload: &[u8]) -> impl Iterator<Item = &[u8]> {
    let layout = || {
        let size = u32::from_le_bytes(payload.get(..4)?.try_into().ok()?) as usize;
        let count = u32::from_le_bytes(payload.get(4..8)?.try_into().ok()?) as usize;
        if size == 0 {
            return None;
        }
        let end = 8usize.checked_add(size.checked_mul(count)?)?;
        Some((size, payload.get(8..end)?))
    };
    let (size, reports) = layout().unwrap_or((1, &[]));
    reports.chunks_exact(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(kind: u8, axes: &[i16]) -> Vec<u8> {
        std::iter::once(kind)
            .chain(axes.iter().flat_map(|value| value.to_le_bytes()))
            .collect()
    }

    #[test]
    fn split_and_combined_reports_preserve_signed_axes() {
        let now = Instant::now();
        let mut motion = Motion::default();
        assert!(motion.report(&report(1, &[100, -200, 300]), now));
        assert!(motion.report(&report(2, &[-400, 500, -600]), now));
        assert_eq!(motion.axes, [100., -200., 300., -400., 500., -600.]);
        let mut combined = Motion::default();
        combined.report(&report(1, &[100, -200, 300, -400, 500, -600]), now);
        assert_eq!(combined.axes, motion.axes);
        assert!(!motion.report(&[1, 0, 0], now));
        assert!(!motion.report(&[3, 255, 255, 255, 255], now));
        assert_eq!(combined.axes, motion.axes);
    }

    #[test]
    fn batched_reports_and_malformed_lengths() {
        let mut payload = Vec::from(7u32.to_le_bytes());
        payload.extend(2u32.to_le_bytes());
        payload.extend(report(1, &[1, 2, 3]));
        payload.extend(report(2, &[4, 5, 6]));
        assert_eq!(hid_reports(&payload).count(), 2);
        payload.pop();
        assert_eq!(hid_reports(&payload).count(), 0);
        assert_eq!(hid_reports(&[0; 8]).count(), 0);
        assert_eq!(hid_reports(&[255; 8]).count(), 0);
        assert_eq!(hid_reports(&[]).count(), 0);
    }

    #[test]
    fn elapsed_time_stop_deadzone_and_stale_input() {
        let now = Instant::now();
        let mut motion = Motion::default();
        motion.report(&report(1, &[100, -2, 3, 0, 0, 0]), now);
        let dt = Duration::from_millis(8);
        assert_eq!(motion.sample(now, dt), [100., 0., 0., 0., 0., 0.]);
        assert_eq!(motion.sample(now, dt * 2), [200., 0., 0., 0., 0., 0.]);
        assert_eq!(motion.sample(now, Duration::from_secs(1))[0], 625.);
        assert_eq!(motion.sample(now + STALE, dt), [0.; 6]);
        motion.report(&report(1, &[100, 0, 0]), now);
        motion.report(&report(1, &[0, 0, 0]), now);
        assert_eq!(motion.sample(now, dt), [0.; 6]);
    }

    #[test]
    fn windows_listener_starts_clears_inactive_input_and_stops() {
        let mut listener =
            SpaceMouse::open(egui::Context::default()).expect("Raw Input registration");
        {
            let mut input = listener.input.lock().unwrap();
            input.active = true;
            input
                .motion
                .report(&report(1, &[100, 200, 300]), Instant::now());
        }
        assert_eq!(listener.poll(false), (false, [0.; 6]));
        assert_eq!(listener.input.lock().unwrap().motion.axes, [0.; 6]);
        drop(listener);
    }
}
