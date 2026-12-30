//! Announcements to the streamer's own screen reader, such as "Connected".
//! Not Deckhand's voice, which is `voice.rs`.
//!
//! This is Pubseed's approach. NVDA and JAWS are spoken to directly, through
//! Prism, so they speak whatever program is in front. Narrator is reached with
//! UI Automation notification events raised from the main window.

use prismer::{Backend, BackendId, Features, Prism};
use std::cell::RefCell;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, NotificationKind_Other,
    NotificationProcessing_All, NotificationProcessing_ImportantMostRecent, ProviderOptions,
    ProviderOptions_ServerSideProvider, UIA_ControlTypePropertyId, UIA_NamePropertyId,
    UIA_PATTERN_ID, UIA_PROPERTY_ID, UIA_WindowControlTypeId, UiaHostProviderFromHwnd,
    UiaRaiseNotificationEvent, UiaReturnRawElementProvider, UiaRootObjectId,
};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, WM_GETOBJECT,
};
use windows::core::{BSTR, Error, IUnknown, Result, implement};

/// The screen readers Prism is asked for. Its own choice of the best one would
/// fall back to a Windows voice, and talk to people who don't use a screen reader.
const READERS: [BackendId; 2] = [BackendId::NVDA, BackendId::JAWS];

thread_local! {
    /// Prism, kept for as long as Deckhand runs; `None` if it couldn't start.
    static PRISM: Option<&'static Prism> = Prism::new().ok().map(|prism| &*Box::leak(Box::new(prism)));
    /// The screen reader last spoken to.
    static READER: RefCell<Option<Backend<'static>>> = const { RefCell::new(None) };
    static PROVIDER: RefCell<Option<IRawElementProviderSimple>> = const { RefCell::new(None) };
}

/// A UI Automation element for the main window that exists only to be the
/// source of notification events.
#[implement(IRawElementProviderSimple)]
struct FrameProvider {
    hwnd: isize,
}

impl IRawElementProviderSimple_Impl for FrameProvider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(Error::empty())
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(if property == UIA_ControlTypePropertyId {
            VARIANT::from(UIA_WindowControlTypeId.0)
        } else if property == UIA_NamePropertyId {
            VARIANT::from("Galactic Deckhand")
        } else {
            VARIANT::default()
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // The default provider keeps the window's controls visible.
        unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as *mut _)) }
    }
}

unsafe extern "system" fn frame_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if msg == WM_GETOBJECT
        && lparam.0 as i32 == UiaRootObjectId
        && let Some(provider) = PROVIDER.with(|p| p.borrow().clone())
    {
        return unsafe { UiaReturnRawElementProvider(hwnd, wparam, lparam, &provider) };
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Makes the main window able to speak through the screen reader.
pub fn install(frame_hwnd: *mut std::ffi::c_void) {
    let provider: IRawElementProviderSimple = FrameProvider {
        hwnd: frame_hwnd as isize,
    }
    .into();
    PROVIDER.with(|p| *p.borrow_mut() = Some(provider));
    unsafe {
        let _ = SetWindowSubclass(HWND(frame_hwnd), Some(frame_proc), 0x5EEE, 0);
    }
}

/// Speaks through the screen reader, whichever program is in front.
/// `interrupt` cuts off what it was saying; otherwise messages queue up, as
/// chat needs.
pub fn announce(text: &str, interrupt: bool) {
    if tell_reader(text, interrupt) {
        return;
    }
    PROVIDER.with(|p| {
        if let Some(provider) = p.borrow().as_ref() {
            let processing = if interrupt {
                NotificationProcessing_ImportantMostRecent
            } else {
                NotificationProcessing_All
            };
            unsafe {
                let _ = UiaRaiseNotificationEvent(
                    provider,
                    NotificationKind_Other,
                    processing,
                    &BSTR::from(text),
                    &BSTR::from("deckhand"),
                );
            }
        }
    });
}

/// Has NVDA or JAWS stop talking.
pub fn stop() {
    READER.with(|reader| {
        if let Some(reader) = reader.borrow().as_ref() {
            let _ = reader.stop();
        }
    });
}

/// Whether the window in front is one of Deckhand's.
pub fn in_front() -> bool {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut process)) };
    process == std::process::id()
}

/// Speaks through NVDA or JAWS. Returns false if neither is running.
fn tell_reader(text: &str, interrupt: bool) -> bool {
    // On braille, it would replace what the user is reading in another program.
    let braille = in_front();
    let say = |reader: &Backend| {
        // Asked every time, as a JAWS that has been closed still says it spoke.
        let said = reader.supports(Features::IS_SUPPORTED_AT_RUNTIME)
            && reader.speak(text, interrupt).is_ok();
        if said && braille {
            // There may be no braille display, which is fine.
            let _ = reader.braille(text);
        }
        said
    };
    READER.with(|reader| {
        let mut reader = reader.borrow_mut();
        if reader.as_ref().is_some_and(say) {
            return true;
        }
        // Not running, or not the one it was.
        *reader = PRISM.with(|prism| {
            let prism = (*prism)?;
            READERS.iter().find_map(|id| {
                let reader = prism.create(*id).ok()?;
                (reader.initialize().is_ok() && say(&reader)).then_some(reader)
            })
        });
        reader.is_some()
    })
}
