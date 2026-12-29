use super::*;
use anyhow::Context;
use core_foundation_sys::{array::*, base::*, number::*, string::*};
use std::{
    ffi::{CStr, CString},
    process::Command,
    ptr,
};
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> Boolean;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, seconds: f32) -> i32;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        key: CFStringRef,
        out: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyActionNames(element: CFTypeRef, out: *mut CFArrayRef) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, name: CFStringRef) -> i32;
    fn AXUIElementSetAttributeValue(element: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut std::ffi::c_void) -> Boolean;
}
// Each wrapper owns one Create/Copy result or retained array entry.
struct Owned(CFTypeRef);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
impl Owned {
    fn new(p: CFTypeRef) -> Option<Self> {
        if p.is_null() {
            None
        } else {
            Some(Self(p))
        }
    }
    fn string(s: &str) -> Result<Self> {
        let c = CString::new(s)?;
        Self::new(unsafe {
            CFStringCreateWithCString(ptr::null(), c.as_ptr(), kCFStringEncodingUTF8).cast()
        })
        .context("CFString allocation")
    }
    fn kind(&self) -> CFTypeID {
        unsafe { CFGetTypeID(self.0) }
    }
    fn is_ax(&self) -> bool {
        self.kind() == unsafe { AXUIElementGetTypeID() }
    }
    fn get(&self, key: &str) -> Option<Self> {
        if !self.is_ax() {
            return None;
        }
        let k = Self::string(key).ok()?;
        let mut v = ptr::null();
        if unsafe { AXUIElementCopyAttributeValue(self.0, k.0.cast(), &mut v) } != 0 {
            return None;
        }
        Self::new(v)
    }
    fn text(&self) -> Option<String> {
        if self.kind() != unsafe { CFStringGetTypeID() } {
            return None;
        }
        let mut buf = [0i8; 1024];
        if unsafe {
            CFStringGetCString(self.0.cast(), buf.as_mut_ptr(), 1024, kCFStringEncodingUTF8)
        } == 0
        {
            return None;
        }
        Some(
            unsafe { CStr::from_ptr(buf.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
        )
    }
    fn label(&self, name: &str) -> String {
        self.get(name).and_then(|s| s.text()).unwrap_or_default()
    }
    fn pair(&self, kind: u32) -> Option<[i32; 2]> {
        if self.kind() != unsafe { AXValueGetTypeID() } {
            return None;
        }
        // CGPoint (1) and CGSize (2) each contain two CGFloats on arm64.
        let mut xy = [0f64; 2];
        if unsafe { AXValueGetValue(self.0, kind, xy.as_mut_ptr().cast()) } == 0 {
            return None;
        }
        Some(xy.map(|x| x.round() as i32))
    }
    fn items(&self, limit: isize) -> Vec<Self> {
        if self.kind() != unsafe { CFArrayGetTypeID() } {
            return vec![];
        }
        let a = self.0.cast();
        (0..limit.min(unsafe { CFArrayGetCount(a) }))
            .filter_map(|i| {
                let v = unsafe { CFArrayGetValueAtIndex(a, i) };
                if v.is_null() {
                    return None;
                }
                Self::new(unsafe { CFRetain(v) })
            })
            .collect()
    }
    fn actions(&self) -> Vec<String> {
        let mut a = ptr::null();
        if unsafe { AXUIElementCopyActionNames(self.0, &mut a) } != 0 {
            return vec![];
        }
        Self::new(a.cast())
            .map(|v| v.items(20).iter().filter_map(Self::text).collect())
            .unwrap_or_default()
    }
    fn check_pid(&self, pid: u32) -> Result<()> {
        let mut actual = 0;
        ensure!(
            self.is_ax()
                && unsafe { AXUIElementGetPid(self.0, &mut actual) } == 0
                && actual > 0
                && actual as u32 == pid,
            "AX owner changed"
        );
        Ok(())
    }
    fn focused(key: &str) -> Result<Self> {
        ensure!(
            unsafe { AXIsProcessTrusted() } != 0,
            "Accessibility unavailable. Use ghost ax-test for an in-process check."
        );
        let system =
            Self::new(unsafe { AXUIElementCreateSystemWide() }).context("AX system unavailable")?;
        unsafe {
            AXUIElementSetMessagingTimeout(system.0, 1.5);
        }
        system
            .get(key)
            .filter(Self::is_ax)
            .context("no focused AX element")
    }
    fn visit(
        &self,
        depth: usize,
        left: &mut usize,
        nodes: &mut Vec<(String, Self)>,
        pid: u32,
    ) -> UiNode {
        *left -= 1;
        let title = self.label("AXTitle");
        let bounds = self
            .get("AXPosition")
            .and_then(|p| p.pair(1))
            .zip(self.get("AXSize").and_then(|s| s.pair(2)))
            .map(|([x, y], [w, h])| [x, y, w, h]);
        let enabled = self.get("AXEnabled").is_none_or(|b| unsafe {
            b.kind() == CFBooleanGetTypeID() && CFBooleanGetValue(b.0.cast())
        });
        let actions = self.actions();
        if enabled && !title.is_empty() && actions.iter().any(|s| s == "AXPress") {
            nodes.push((title.clone(), Self(unsafe { CFRetain(self.0) })));
        }
        let mut children = vec![];
        if depth < 8 && *left > 0 {
            if let Some(array) = self.get("AXChildren") {
                for child in array.items(*left as isize) {
                    if *left == 0 {
                        break;
                    }
                    if child.check_pid(pid).is_ok() {
                        children.push(child.visit(depth + 1, left, nodes, pid))
                    }
                }
            }
        }
        UiNode {
            role: self.label("AXRole"),
            title,
            bounds,
            enabled,
            actions,
            children,
        }
    }
}
impl Desktop {
    fn front(&self) -> Result<(Owned, u32)> {
        let selected = self.require(None)?;
        let app = Owned::focused("AXFocusedApplication")?;
        let mut pid = 0;
        ensure!(
            unsafe { AXUIElementGetPid(app.0, &mut pid) } == 0 && pid > 0,
            "unknown application owner"
        );
        let mut path = [0u8; 4096];
        let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
        ensure!(
            n > 0 && n as usize <= path.len(),
            "unavailable application identity"
        );
        let expected = format!("/System/Applications/{selected}.app/Contents/MacOS/{selected}");
        ensure!(
            &path[..n as usize] == expected.as_bytes(),
            "frontmost application is not the selected system binary"
        );
        Ok((app, pid as u32))
    }
    fn window(&self) -> Result<(Owned, u32)> {
        let (app, pid) = self.front()?;
        let window = app
            .get("AXFocusedWindow")
            .filter(Owned::is_ax)
            .context("missing focused window")?;
        window.check_pid(pid)?;
        Ok((window, pid))
    }
}
impl UiPerception for Desktop {
    fn tree(&self) -> Result<UiNode> {
        let (win, pid) = self.window()?;
        let tree = win.visit(0, &mut 256, &mut vec![], pid);
        ensure!(
            self.front()?.1 == pid,
            "application changed during inspection"
        );
        Ok(tree)
    }
    fn click(&self, title: &str) -> Result<()> {
        let (window, pid) = self.window()?;
        press(&window, title, pid)
    }
    fn type_text(&self, text: &str) -> Result<()> {
        let (_, pid) = self.window()?;
        let field = Owned::focused("AXFocusedUIElement")?;
        field.check_pid(pid)?;
        ensure!(self.front()?.1 == pid, "application changed");
        set_text(&field, text)
    }
    fn focus(&self, app: &str) -> Result<()> {
        let name = self.require(Some(app))?;
        ensure!(
            Command::new("/usr/bin/open")
                .env_clear()
                .arg(format!("/System/Applications/{name}.app"))
                .status()?
                .success(),
            "application launch failed"
        );
        Ok(())
    }
}
fn press(window: &Owned, title: &str, pid: u32) -> Result<()> {
    let mut nodes = vec![];
    window.visit(0, &mut 256, &mut nodes, pid);
    let mut matches = nodes.iter().filter(|(t, _)| t == title);
    let (_, element) = matches
        .next()
        .context("no pressable element with that title")?;
    ensure!(matches.next().is_none(), "ambiguous AX title");
    element.check_pid(pid)?;
    Owned::focused("AXFocusedApplication")?.check_pid(pid)?;
    let name = Owned::string("AXPress")?;
    ensure!(
        unsafe { AXUIElementPerformAction(element.0, name.0.cast()) } == 0,
        "AXPress failed"
    );
    Ok(())
}
fn set_text(field: &Owned, text: &str) -> Result<()> {
    ensure!(
        matches!(
            field.label("AXRole").as_str(),
            "AXTextArea" | "AXTextField" | "AXComboBox"
        ) && field.label("AXSubrole") != "AXSecureTextField",
        "focus a non-secure text field"
    );
    let key = Owned::string("AXValue")?;
    let value = Owned::string(text)?;
    ensure!(
        unsafe { AXUIElementSetAttributeValue(field.0, key.0.cast(), value.0) } == 0,
        "AXValue update failed"
    );
    Ok(())
}

fn test_window(pid: u32) -> Result<Owned> {
    let app = Owned::focused("AXFocusedApplication")?;
    app.check_pid(pid)?;
    let window = app.get("AXFocusedWindow").context("fixture not in focus")?;
    window.check_pid(pid)?;
    ensure!(
        window.label("AXTitle") == "GhostOS AX Test",
        "unexpected window"
    );
    Ok(window)
}
impl Desktop {
    /// Check current process trust without reading any screen contents.
    pub fn trusted() -> bool {
        unsafe { AXIsProcessTrusted() != 0 }
    }
    /// Inspect only a foreground test window owned by the given PID.
    pub fn test_tree(pid: u32) -> Result<UiNode> {
        let win = test_window(pid)?;
        let mut nodes = vec![];
        let tree = win.visit(0, &mut 256, &mut nodes, pid);
        ensure!(
            nodes.iter().any(|(title, _)| title == "Verify GhostOS"),
            "fixture not ready"
        );
        Ok(tree)
    }
    /// Drive the dedicated test window, rechecking the foreground PID before pressing.
    pub fn verify_window(pid: u32) -> Result<()> {
        test_window(pid)?;
        let field = Owned::focused("AXFocusedUIElement")?;
        field.check_pid(pid)?;
        set_text(&field, "GhostOS AX 2026")?;
        ensure!(
            field.label("AXValue") == "GhostOS AX 2026",
            "AXValue readback mismatch"
        );
        press(&test_window(pid)?, "Verify GhostOS", pid)
    }
}
