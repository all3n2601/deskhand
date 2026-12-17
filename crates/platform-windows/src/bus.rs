//! UI Automation transport. Compiled on every OS; the COM calls exist only on Windows.
#[cfg(windows)]
mod live {
    use crate::model::{El, RawEvent, RawSink, Uia, UiaPlatform};
    use crate::roles::{self, process_app_name, WINDOW};
    use deskhand_core::{Bounds, Check, ErrorCode};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::core::{implement, Interface, BSTR, Ref};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData};
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        IUIAutomation2,
        CUIAutomation, HWINEVENTHOOK, IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler, IUIAutomationEventHandler_Impl,
        SetWinEventHook, UnhookWinEvent,
        IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationInvokePattern,
        IUIAutomationPropertyChangedEventHandler, IUIAutomationPropertyChangedEventHandler_Impl,
        IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Children,
        TreeScope_Subtree, UIA_EVENT_ID, UIA_NamePropertyId, UIA_PROPERTY_ID, UIA_ValueValuePropertyId,
        UIA_Window_WindowClosedEventId, UIA_Window_WindowOpenedEventId, UIA_InvokePatternId,
        UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetForegroundWindow, GetWindowLongPtrW, GetWindowThreadProcessId, MsgWaitForMultipleObjects,
        PeekMessageW, TranslateMessage, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_FOCUS, EVENT_OBJECT_NAMECHANGE,
        EVENT_OBJECT_VALUECHANGE, GWL_STYLE, MSG, PM_REMOVE, QS_ALLINPUT, WINEVENT_OUTOFCONTEXT,
    };

    const ES_MULTILINE: isize = 0x4;

    fn ensure_com() {
        std::thread_local! {
            static READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        READY.with(|ready| {
            if !ready.get() {
                unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
                ready.set(true);
            }
        });
    }

    fn unavailable<E>(_: E) -> ErrorCode {
        ErrorCode::Unavailable
    }

    fn process_name(pid: i32) -> Option<String> {
        if pid <= 0 {
            return None;
        }
        let pid = pid as u32;
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
            CloseHandle(handle).ok()?;
            if ok.is_err() {
                return None;
            }
            let text = String::from_utf16_lossy(&buf[..len as usize]);
            let name = process_app_name(&text);
            if name.is_empty() { None } else { Some(name.to_string()) }
        }
    }

    fn runtime_key(el: &IUIAutomationElement) -> Option<String> {
        unsafe {
            let sa = el.GetRuntimeId().ok()?;
            if sa.is_null() {
                return None;
            }
            let lower = match SafeArrayGetLBound(sa, 1) {
                Ok(v) => v,
                Err(_) => {
                    let _ = SafeArrayDestroy(sa);
                    return None;
                }
            };
            let upper = match SafeArrayGetUBound(sa, 1) {
                Ok(v) => v,
                Err(_) => {
                    let _ = SafeArrayDestroy(sa);
                    return None;
                }
            };
            let mut data = std::ptr::null_mut();
            if SafeArrayAccessData(sa, &mut data).is_err() {
                let _ = SafeArrayDestroy(sa);
                return None;
            }
            let n = (upper - lower + 1).max(0) as usize;
            let nums = std::slice::from_raw_parts(data as *const i32, n);
            let key = nums.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(".");
            let _ = SafeArrayUnaccessData(sa);
            let _ = SafeArrayDestroy(sa);
            if key.is_empty() { None } else { Some(key) }
        }
    }

    const CONNECTION_TIMEOUT_MS: u32 = 2000;
    const TRANSACTION_TIMEOUT_MS: u32 = 3000;
    /// Elements remembered before the cache is emptied (a full read is at most 2,000).
    const MAX_CACHED: usize = 10_000;

    struct Bus {
        auto: IUIAutomation,
        cache: Mutex<HashMap<String, IUIAutomationElement>>,
    }

    // CUIAutomation is the free-threaded coclass. These pointers are only used on threads
    // that have called CoInitializeEx(COINIT_MULTITHREADED).
    unsafe impl Send for Bus {}
    unsafe impl Sync for Bus {}

    fn control_id(el: &IUIAutomationElement) -> u32 {
        unsafe { el.CurrentControlType() }.map(|id| id.0 as u32).unwrap_or(0)
    }

    impl Bus {
        fn connect() -> Result<Self, String> {
            ensure_com();
            let auto: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
                .map_err(|e| format!("UI Automation is not available: {e}"))?;
            // The defaults are 2 s to connect and 20 s per call: one hung app would stall a whole read.
            if let Ok(a2) = auto.cast::<IUIAutomation2>() {
                unsafe {
                    let _ = a2.SetConnectionTimeout(CONNECTION_TIMEOUT_MS);
                    let _ = a2.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS);
                }
            }
            Ok(Self { auto, cache: Mutex::new(HashMap::new()) })
        }

        /// Forget elements read earlier, once there are many. Every element ever seen would otherwise
        /// stay alive (and a stale COM object with it) for as long as the daemon runs. Done only at the
        /// start of a walk, which re-reads from the windows down, so no walk loses what it just read.
        fn trim_cache(&self) {
            let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if c.len() > MAX_CACHED {
                c.clear();
            }
        }

        fn intern(&self, el: &IUIAutomationElement) -> Option<El> {
            let key = runtime_key(el)?;
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key.clone(), el.clone());
            Some(key)
        }

        fn element(&self, el: &El) -> Option<IUIAutomationElement> {
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).get(el).cloned()
        }

        fn root_children(&self) -> Vec<IUIAutomationElement> {
            let Ok(root) = (unsafe { self.auto.GetRootElement() }) else { return vec![] };
            let Ok(walker) = (unsafe { self.auto.ControlViewWalker() }) else { return vec![] };
            let mut out = vec![];
            let mut child = unsafe { walker.GetFirstChildElement(&root) }.ok();
            while let Some(el) = child {
                out.push(el.clone());
                child = unsafe { walker.GetNextSiblingElement(&el) }.ok();
            }
            out
        }
    }

    fn multiline(el: &IUIAutomationElement) -> bool {
        let control = control_id(el);
        if control == roles::DOCUMENT {
            return true;
        }
        if control != roles::EDIT {
            return false;
        }
        let hwnd = unsafe { el.CurrentNativeWindowHandle() }.unwrap_or_default();
        if hwnd.is_invalid() {
            return false;
        }
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        style & ES_MULTILINE != 0
    }

    impl Uia for Bus {
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> {
            self.trim_cache();
            let mut out = vec![];
            for el in self.root_children() {
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if process_name(pid).as_deref() != Some(app) {
                    continue;
                }
                // Top-level windows only. A pane that happens to share the process (the
                // desktop's own bits) is not an app window.
                let kind = control_id(&el);
                if kind != WINDOW {
                    continue;
                }
                if let Some(key) = self.intern(&el) {
                    out.push(key);
                }
            }
            Ok(out)
        }

        fn app_names(&self) -> Result<Vec<String>, ErrorCode> {
            let mut names = Vec::new();
            for el in self.root_children() {
                if control_id(&el) != WINDOW {
                    continue;
                }
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if let Some(name) = process_name(pid) {
                    if !names.contains(&name) {
                        names.push(name);
                    }
                }
            }
            names.sort();
            Ok(names)
        }

        fn name(&self, el: &El) -> Option<String> {
            let el = self.element(el)?;
            let b = unsafe { el.CurrentName() }.ok()?;
            Some(String::from_utf16_lossy(&b))
        }

        fn control_type(&self, el: &El) -> u32 {
            self.element(el).map(|el| control_id(&el)).unwrap_or(0)
        }

        fn is_offscreen(&self, el: &El) -> Option<bool> {
            let el = self.element(el)?;
            match unsafe { el.CurrentIsOffscreen() } {
                Ok(v) => Some(v.as_bool()),
                Err(_) => None,
            }
        }

        // NOT verified outside CI: only the `windows-uia` job's real session exercises this read.
        fn bounds(&self, el: &El) -> Option<Bounds> {
            let r = unsafe { self.element(el)?.CurrentBoundingRectangle() }.ok()?;
            // an empty rectangle is what UI Automation says for "no position" (and for off-screen elements)
            let (w, h) = (r.right.checked_sub(r.left)?, r.bottom.checked_sub(r.top)?);
            (w > 0 && h > 0).then(|| Bounds::new(r.left, r.top, w, h))
        }

        fn is_password(&self, el: &El) -> bool {
            self.element(el).and_then(|el| unsafe { el.CurrentIsPassword() }.ok()).is_some_and(|v| v.as_bool())
        }

        fn is_multiline(&self, el: &El) -> bool {
            self.element(el).is_some_and(|el| multiline(&el))
        }

        fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let walker = unsafe { self.auto.ControlViewWalker() }.map_err(unavailable)?;
            let mut out = vec![];
            let mut child = unsafe { walker.GetFirstChildElement(&el) }.ok();
            while let Some(c) = child {
                if let Some(key) = self.intern(&c) {
                    out.push(key);
                }
                child = unsafe { walker.GetNextSiblingElement(&c) }.ok();
            }
            Ok(out)
        }

        fn value(&self, el: &El) -> Option<String> {
            let el = self.element(el)?;
            if unsafe { el.CurrentIsPassword() }.ok().is_some_and(|v| v.as_bool()) {
                return None;
            }
            let pattern: IUIAutomationValuePattern = unsafe { el.GetCurrentPatternAs(UIA_ValuePatternId) }.ok()?;
            let b: BSTR = unsafe { pattern.CurrentValue() }.ok()?;
            Some(String::from_utf16_lossy(&b))
        }

        fn can_value(&self, el: &El) -> bool {
            let Some(el) = self.element(el) else { return false };
            unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.is_ok()
        }

        fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let pattern: IUIAutomationValuePattern = unsafe { el.GetCurrentPatternAs(UIA_ValuePatternId) }.map_err(|_| ErrorCode::Unsupported)?;
            let value = BSTR::from(text);
            unsafe { pattern.SetValue(&value) }.map_err(unavailable)
        }

        fn can_invoke(&self, el: &El) -> bool {
            let Some(el) = self.element(el) else { return false };
            unsafe {
                el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId).is_ok()
                    || el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).is_ok()
                    || el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId).is_ok()
            }
        }

        fn invoke(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            unsafe {
                if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                    return p.Invoke().map_err(unavailable);
                }
                if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                    return p.Toggle().map_err(unavailable);
                }
                if let Ok(p) = el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId) {
                    return p.Select().map_err(unavailable);
                }
            }
            Err(ErrorCode::Unsupported)
        }

        fn foreground(&self) -> Option<String> {
            unsafe {
                let hwnd = GetForegroundWindow();
                if hwnd.0.is_null() {
                    return None;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                process_name(pid as i32)
            }
        }

        fn diagnostics(&self) -> Vec<Check> {
            let apps = self.app_names().map(|n| format!("{}: {}", n.len(), n.join(", ")));
            vec![
                Check::new("ui automation", true, "connected"),
                Check::new("applications visible", apps.is_ok(), match apps {
                    Ok(n) => n,
                    Err(e) => e.to_string(),
                })
                .with_fix("run deskhand from the signed-in interactive desktop (not an SSH session or a service), then run `deskhand doctor` again"),
            ]
        }

        fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
            let windows = self.windows(app)?;
            if windows.is_empty() {
                return Err(ErrorCode::NotFound);
            }
            let stop = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&stop);
            let app_name = app.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            let sink = Arc::new(Mutex::new(Some(sink)));
            // Handlers are registered on the watch thread. UI Automation delivers them
            // there only, and only if that thread is an STA pumping messages.
            let start = WatchStart { app: app_name, sink };
            let handle = std::thread::spawn(move || start.run(&flag, tx));
            if rx.recv().ok() != Some(true) {
                let _ = handle.join();
                return Err(ErrorCode::Unavailable);
            }
            Ok(Box::new(move || {
                stop.store(true, Ordering::SeqCst);
                let _ = handle.join();
            }))
        }
    }

    struct HookState {
        auto: IUIAutomation,
        sink: Arc<Mutex<Option<RawSink>>>,
        app: String,
    }

    thread_local! {
        static HOOK: RefCell<Option<HookState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn on_win_event(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: windows::Win32::Foundation::HWND,
        id_object: i32,
        _id_child: i32,
        _thread: u32,
        _time: u32,
    ) {
        let kind = match event {
            EVENT_OBJECT_VALUECHANGE => "value",
            EVENT_OBJECT_NAMECHANGE => "name",
            EVENT_OBJECT_FOCUS => "focus",
            // A top-level window uses OBJID_WINDOW (0). Child controls use other object ids.
            EVENT_OBJECT_CREATE if id_object == 0 => "window_open",
            EVENT_OBJECT_DESTROY if id_object == 0 => "window_close",
            _ => return,
        };
        let Some(state) = HOOK.with(|slot| {
            slot.borrow().as_ref().map(|s| HookState {
                auto: s.auto.clone(),
                sink: Arc::clone(&s.sink),
                app: s.app.clone(),
            })
        }) else { return };
        if kind == "window_close" {
            emit(&state.sink, kind, String::new());
            return;
        }
        if hwnd.is_invalid() {
            return;
        }
        let Ok(el) = (unsafe { state.auto.ElementFromHandle(hwnd) }) else { return };
        let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
        if process_name(pid).as_deref() != Some(state.app.as_str()) {
            return;
        }
        if kind == "window_open" && control_id(&el) != WINDOW {
            return;
        }
        let Some(key) = runtime_key(&el) else { return };
        emit(&state.sink, kind, key);
    }

    struct WatchStart {
        app: String,
        sink: Arc<Mutex<Option<RawSink>>>,
    }

    fn top_windows(auto: &IUIAutomation, app: &str) -> Vec<IUIAutomationElement> {
        let Ok(root) = (unsafe { auto.GetRootElement() }) else { return vec![] };
        let Ok(walker) = (unsafe { auto.ControlViewWalker() }) else { return vec![] };
        let mut out = vec![];
        let mut child = unsafe { walker.GetFirstChildElement(&root) }.ok();
        while let Some(el) = child {
            let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
            if process_name(pid).as_deref() == Some(app) && control_id(&el) == WINDOW {
                out.push(el.clone());
            }
            child = unsafe { walker.GetNextSiblingElement(&el) }.ok();
        }
        out
    }

    impl WatchStart {
        /// STA plus a message pump: UI Automation calls the handlers on this thread only
        /// when its queue is dispatched. The automation object is created here so the
        /// hidden event window belongs to this thread.
        fn run(self, flag: &AtomicBool, ready: std::sync::mpsc::Sender<bool>) {
            let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let release_com = started.is_ok();
            let fail = |release_com: bool, ready: std::sync::mpsc::Sender<bool>| {
                let _ = ready.send(false);
                if release_com {
                    unsafe { CoUninitialize() };
                }
            };
            let Ok(auto) = (unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }) else {
                fail(release_com, ready);
                return;
            };
            let targets = top_windows(&auto, &self.app);
            if targets.is_empty() {
                fail(release_com, ready);
                return;
            }
            let Ok(handlers) = install_handlers(&auto, &targets, &self.app, Arc::clone(&self.sink)) else {
                fail(release_com, ready);
                return;
            };
            // WinForms speaks MSAA. That proxy updates the tree but does not raise UI Automation
            // property events, so a value change is also observed as a WinEvent on this thread.
            let pid = unsafe { targets[0].CurrentProcessId() }.unwrap_or(0).max(0) as u32;
            HOOK.with(|slot| {
                *slot.borrow_mut() = Some(HookState {
                    auto: auto.clone(),
                    sink: Arc::clone(&self.sink),
                    app: self.app.clone(),
                });
            });
            let hook = unsafe {
                SetWinEventHook(EVENT_OBJECT_CREATE, EVENT_OBJECT_VALUECHANGE, None, Some(on_win_event), pid, 0, WINEVENT_OUTOFCONTEXT)
            };
            // Tell the caller the watch is live before blocking in the pump. Sending this
            // afterwards deadlocks: the caller is waiting in order to set the stop flag.
            let _ = ready.send(true);
            while !flag.load(Ordering::SeqCst) {
                unsafe {
                    let _ = MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            if !hook.is_invalid() {
                unsafe { let _ = UnhookWinEvent(hook); };
            }
            HOOK.with(|slot| *slot.borrow_mut() = None);
            *self.sink.lock().unwrap_or_else(|p| p.into_inner()) = None;
            remove_handlers(&auto, &handlers);
            if release_com {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct Handlers {
        prop: IUIAutomationPropertyChangedEventHandler,
        focus: IUIAutomationFocusChangedEventHandler,
        window: IUIAutomationEventHandler,
        targets: Vec<IUIAutomationElement>,
        root: Option<IUIAutomationElement>,
    }

    fn install_handlers(
        auto: &IUIAutomation,
        targets: &[IUIAutomationElement],
        app: &str,
        sink: Arc<Mutex<Option<RawSink>>>,
    ) -> Result<Handlers, ()> {
        let prop: IUIAutomationPropertyChangedEventHandler = PropHandler { sink: Arc::clone(&sink) }.into();
        let focus: IUIAutomationFocusChangedEventHandler = FocusHandler { sink: Arc::clone(&sink), app: app.to_string() }.into();
        let window: IUIAutomationEventHandler = WindowHandler { sink }.into();
        let cache = unsafe { auto.CreateCacheRequest() }.map_err(|_| ())?;
        let props = [UIA_ValueValuePropertyId, UIA_NamePropertyId];
        for el in targets {
            unsafe { auto.AddPropertyChangedEventHandlerNativeArray(el, TreeScope_Subtree, &cache, &prop, &props) }
                .map_err(|_| ())?;
        }
        unsafe { auto.AddFocusChangedEventHandler(None, &focus) }.map_err(|_| ())?;
        let root = unsafe { auto.GetRootElement() }.ok();
        if let Some(root) = &root {
            unsafe { auto.AddAutomationEventHandler(UIA_Window_WindowOpenedEventId, root, TreeScope_Children, None, &window) }
                .map_err(|_| ())?;
            unsafe { auto.AddAutomationEventHandler(UIA_Window_WindowClosedEventId, root, TreeScope_Children, None, &window) }
                .map_err(|_| ())?;
        }
        Ok(Handlers { prop, focus, window, targets: targets.to_vec(), root })
    }

    fn remove_handlers(auto: &IUIAutomation, h: &Handlers) {
        unsafe {
            for el in &h.targets {
                let _ = auto.RemovePropertyChangedEventHandler(el, &h.prop);
            }
            let _ = auto.RemoveFocusChangedEventHandler(&h.focus);
            if let Some(root) = &h.root {
                let _ = auto.RemoveAutomationEventHandler(UIA_Window_WindowOpenedEventId, root, &h.window);
                let _ = auto.RemoveAutomationEventHandler(UIA_Window_WindowClosedEventId, root, &h.window);
            }
        }
    }

    fn emit(sink: &Mutex<Option<RawSink>>, kind: &str, source: El) {
        if let Some(s) = sink.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            s(RawEvent { kind: kind.into(), source });
        }
    }

    #[implement(IUIAutomationPropertyChangedEventHandler)]
    struct PropHandler {
        sink: Arc<Mutex<Option<RawSink>>>,
    }

    impl IUIAutomationPropertyChangedEventHandler_Impl for PropHandler_Impl {
        fn HandlePropertyChangedEvent(&self, sender: Ref<IUIAutomationElement>, propertyid: UIA_PROPERTY_ID, _newvalue: &VARIANT) -> windows::core::Result<()> {
            let Some(sender) = sender.as_ref() else { return Ok(()) };
            let Some(key) = runtime_key(sender) else { return Ok(()) };
            let kind = if propertyid == UIA_ValueValuePropertyId { "value" } else if propertyid == UIA_NamePropertyId { "name" } else { return Ok(()) };
            emit(&self.sink, kind, key);
            Ok(())
        }
    }

    #[implement(IUIAutomationFocusChangedEventHandler)]
    struct FocusHandler {
        sink: Arc<Mutex<Option<RawSink>>>,
        app: String,
    }

    impl IUIAutomationFocusChangedEventHandler_Impl for FocusHandler_Impl {
        fn HandleFocusChangedEvent(&self, sender: Ref<IUIAutomationElement>) -> windows::core::Result<()> {
            let Some(sender) = sender.as_ref() else { return Ok(()) };
            let pid = unsafe { sender.CurrentProcessId() }.unwrap_or(0);
            if process_name(pid).as_deref() != Some(self.app.as_str()) {
                return Ok(());
            }
            let Some(key) = runtime_key(sender) else { return Ok(()) };
            emit(&self.sink, "focus", key);
            Ok(())
        }
    }

    #[implement(IUIAutomationEventHandler)]
    struct WindowHandler {
        sink: Arc<Mutex<Option<RawSink>>>,
    }

    impl IUIAutomationEventHandler_Impl for WindowHandler_Impl {
        fn HandleAutomationEvent(&self, sender: Ref<IUIAutomationElement>, eventid: UIA_EVENT_ID) -> windows::core::Result<()> {
            if eventid == UIA_Window_WindowClosedEventId {
                emit(&self.sink, "window_close", String::new());
                return Ok(());
            }
            if eventid == UIA_Window_WindowOpenedEventId {
                let key = sender.as_ref().and_then(runtime_key).unwrap_or_default();
                emit(&self.sink, "window_open", key);
            }
            Ok(())
        }
    }

    #[derive(Clone, Default)]
    pub struct LazyBus {
        inner: Arc<Mutex<Option<Arc<Bus>>>>,
    }

    impl LazyBus {
        fn bus(&self) -> Result<Arc<Bus>, ErrorCode> {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(b) = g.as_ref() {
                return Ok(Arc::clone(b));
            }
            let b = Arc::new(Bus::connect().map_err(unavailable)?);
            *g = Some(Arc::clone(&b));
            Ok(b)
        }
    }

    impl Uia for LazyBus {
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> { self.bus()?.windows(app) }
        fn app_names(&self) -> Result<Vec<String>, ErrorCode> { self.bus()?.app_names() }
        fn name(&self, el: &El) -> Option<String> { self.bus().ok()?.name(el) }
        fn control_type(&self, el: &El) -> u32 { self.bus().map(|b| b.control_type(el)).unwrap_or(0) }
        fn is_offscreen(&self, el: &El) -> Option<bool> { self.bus().ok()?.is_offscreen(el) }
        fn bounds(&self, el: &El) -> Option<Bounds> { self.bus().ok()?.bounds(el) }
        fn is_password(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.is_password(el)) }
        fn is_multiline(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.is_multiline(el)) }
        fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.bus()?.children(el) }
        fn value(&self, el: &El) -> Option<String> { self.bus().ok()?.value(el) }
        fn can_value(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.can_value(el)) }
        fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode> { self.bus()?.set_value(el, text) }
        fn can_invoke(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.can_invoke(el)) }
        fn invoke(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.invoke(el) }
        fn foreground(&self) -> Option<String> { self.bus().ok()?.foreground() }
        fn diagnostics(&self) -> Vec<Check> {
            match Bus::connect() {
                Ok(b) => b.diagnostics(),
                Err(e) => vec![Check::new("ui automation", false, e)
                    .with_fix("UI Automation is built into Windows: run deskhand from the signed-in interactive desktop (not an SSH session or a service)")],
            }
        }
        fn watch(&self, app: &str, sink: RawSink) -> Result<Box<dyn FnOnce() + Send>, ErrorCode> {
            self.bus()?.watch(app, sink)
        }
    }

    pub type WindowsPlatform = UiaPlatform<LazyBus>;

    impl WindowsPlatform {
        pub fn connect() -> Self {
            UiaPlatform::new(LazyBus::default())
        }
    }
}

#[cfg(windows)]
pub use live::WindowsPlatform;

#[cfg(not(windows))]
pub struct WindowsPlatform;

#[cfg(not(windows))]
impl WindowsPlatform {
    pub fn connect() -> Self {
        Self
    }
}
