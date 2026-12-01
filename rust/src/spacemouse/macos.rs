//! The macOS driver is optional and loaded from its system installation.
use eframe::egui;
use std::{
    ffi::{c_char, c_int, c_void},
    sync::Mutex,
};

type Message = unsafe extern "C" fn(u32, u32, *const u8);
type Install = unsafe extern "C" fn(Option<Message>, *const c_void, *const c_void, bool) -> i16;
type Register = unsafe extern "C" fn(u32, *mut u8, u16, u32) -> u16;
type Control = unsafe extern "C" fn(u16, u32, i32, *mut i32) -> i16;
type Unregister = unsafe extern "C" fn(u16);
type Cleanup = unsafe extern "C" fn();

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlclose(handle: *mut c_void) -> c_int;
}

#[derive(Default)]
struct Input {
    client: u16,
    active: bool,
    buttons: u32,
    fit: bool,
    axes: [f32; 6],
    context: Option<egui::Context>,
}
static INPUT: Mutex<Input> = Mutex::new(Input {
    client: 0,
    active: false,
    buttons: 0,
    fit: false,
    axes: [0.; 6],
    context: None,
});

unsafe extern "C" fn message(_: u32, kind: u32, pointer: *const u8) {
    if kind != 0x33645352 || pointer.is_null() {
        return;
    }
    let Ok(mut input) = INPUT.lock() else {
        return;
    };
    // ConnexionDeviceState is packed. The driver owns the payload for this callback.
    let field = |offset| unsafe { pointer.add(offset).cast::<u16>().read_unaligned() };
    if !input.active || field(2) != input.client {
        return;
    }
    match field(4) {
        2 => {
            let buttons = unsafe { pointer.add(44).cast::<u32>().read_unaligned() };
            input.fit |= buttons & !input.buttons & 2 != 0;
            input.buttons = buttons;
        }
        3 => {
            for (i, axis) in input.axes.iter_mut().enumerate() {
                *axis += field(30 + i * 2) as i16 as f32;
            }
        }
        _ => return,
    }
    if let Some(context) = &input.context {
        context.request_repaint();
    }
}

pub(crate) struct SpaceMouse {
    library: *mut c_void,
    client: u16,
    active: bool,
    control: Control,
    unregister: Unregister,
    cleanup: Cleanup,
}

impl SpaceMouse {
    pub(crate) fn open(context: egui::Context) -> Option<Self> {
        let library = unsafe {
            dlopen(
                c"/Library/Frameworks/3DconnexionClient.framework/3DconnexionClient".as_ptr(),
                6,
            )
        };
        if library.is_null() {
            return None;
        }
        let load = || {
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let name = std::ffi::CStr::from_bytes_with_nul(concat!($name, "\0").as_bytes())
                        .unwrap();
                    let pointer = unsafe { dlsym(library, name.as_ptr()) };
                    if pointer.is_null() {
                        return None;
                    }
                    unsafe { std::mem::transmute::<*mut c_void, $ty>(pointer) }
                }};
            }
            let install = symbol!("SetConnexionHandlers", Install);
            let register = symbol!("RegisterConnexionClient", Register);
            let control = symbol!("ConnexionClientControl", Control);
            let unregister = symbol!("UnregisterConnexionClient", Unregister);
            let cleanup = symbol!("CleanupConnexionHandlers", Cleanup);
            if unsafe { install(Some(message), std::ptr::null(), std::ptr::null(), false) } != 0 {
                return None;
            }
            let mut name = *b"\x08Beaver3D";
            let client = unsafe { register(0x2B2B2B2B, name.as_mut_ptr(), 1, 0x3FFF) };
            if client == 0 {
                unsafe {
                    cleanup();
                }
                return None;
            }
            let mask = unsafe { dlsym(library, c"SetConnexionClientButtonMask".as_ptr()) };
            if !mask.is_null() {
                let set_mask = unsafe {
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn(u16, u32)>(mask)
                };
                unsafe {
                    set_mask(client, 2);
                }
            }
            *INPUT.lock().unwrap() = Input {
                client,
                context: Some(context),
                ..Input::default()
            };
            Some(Self {
                library,
                client,
                active: false,
                control,
                unregister,
                cleanup,
            })
        };
        let result = load();
        if result.is_none() {
            unsafe {
                dlclose(library);
            }
        }
        result
    }

    pub(crate) fn poll(&mut self, active: bool) -> (bool, [f32; 6]) {
        if active != self.active {
            self.active = active;
            {
                let mut input = INPUT.lock().unwrap();
                input.active = active;
                input.axes = [0.; 6];
                input.fit = false;
                input.buttons = 0;
            }
            let command = if active { 0x33646163 } else { 0x33646463 };
            unsafe {
                (self.control)(self.client, command, 0, &mut 0);
            }
        }
        let mut input = INPUT.lock().unwrap();
        (
            std::mem::take(&mut input.fit),
            std::mem::take(&mut input.axes),
        )
    }
}

impl Drop for SpaceMouse {
    fn drop(&mut self) {
        *INPUT.lock().unwrap() = Input::default();
        unsafe {
            (self.unregister)(self.client);
            (self.cleanup)();
            dlclose(self.library);
        }
    }
}
