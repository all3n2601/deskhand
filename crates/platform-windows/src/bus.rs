//! UI Automation transport. Compiled on every OS; the COM calls exist only on Windows.
/// Environment switch that disables UI Automation `CacheRequest` so benchmarks can compare cached vs uncached reads.
pub fn cache_disabled() -> bool {
    matches!(std::env::var("DESKHAND_NO_CACHE").as_deref(), Ok("1") | Ok("true") | Ok("TRUE"))
}

#[cfg(windows)]
mod live {
    use crate::input::{human_idle_ms, KeyCode, KeyEvent};
    use crate::model::{CachedTree, El, RangeInfo, RawEvent, RawSink, Uia, UiaPlatform, WindowFacts, MAX_DEPTH};
    use crate::roles::{self, process_app_name, WINDOW};
    use deskhand_core::{Bounds, Check, ErrorCode};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::core::{implement, Interface, BSTR, Ref};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, SAFEARRAY,
    };
    use windows::Win32::System::Ole::{SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData};
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::System::Variant::{VariantClear, VARENUM, VARIANT, VT_ARRAY, VT_BOOL, VT_BSTR, VT_I4};
    use windows::Win32::UI::Accessibility::{
        IUIAutomation2, IUIAutomationCacheRequest,
        CUIAutomation, HWINEVENTHOOK, IUIAutomation, IUIAutomationElement, IUIAutomationEventHandler, IUIAutomationEventHandler_Impl,
        SetWinEventHook, UnhookWinEvent,
        IUIAutomationFocusChangedEventHandler, IUIAutomationFocusChangedEventHandler_Impl, IUIAutomationInvokePattern,
        IUIAutomationPropertyChangedEventHandler, IUIAutomationPropertyChangedEventHandler_Impl,
        IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationValuePattern, TreeScope_Children,
        TreeScope, TreeScope_Element, TreeScope_Subtree, UIA_BoundingRectanglePropertyId,
        UIA_ControlTypePropertyId, UIA_EVENT_ID, UIA_IsOffscreenPropertyId,
        UIA_IsPasswordPropertyId, UIA_IsValuePatternAvailablePropertyId, UIA_NamePropertyId,
        UIA_NativeWindowHandlePropertyId, UIA_PROPERTY_ID, UIA_ProcessIdPropertyId, UIA_RuntimeIdPropertyId,
        UIA_ValueValuePropertyId,
        UIA_Window_WindowClosedEventId, UIA_Window_WindowOpenedEventId, UIA_InvokePatternId,
        UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
        ExpandCollapseState_Expanded, IUIAutomationExpandCollapsePattern, IUIAutomationRangeValuePattern,
        IUIAutomationScrollItemPattern, IUIAutomationTextPattern, IUIAutomationTextRange, TextPatternRangeEndpoint_End,
        TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_ExpandCollapsePatternId, UIA_RangeValuePatternId,
        UIA_ScrollItemPatternId, UIA_TextPatternId, IUIAutomationTransformPattern, IUIAutomationWindowPattern, UIA_TransformPatternId,
        UIA_WindowPatternId, UIA_WindowIsModalPropertyId, WindowVisualState_Minimized, WindowVisualState_Normal,
    };
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetLastInputInfo, IsWindowEnabled, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, LASTINPUTINFO, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
        GetAncestor, GetClassNameW, GetParent, GetWindow, MsgWaitForMultipleObjects, PeekMessageW, PostMessageW, SendMessageTimeoutW, GA_ROOT, SMTO_ABORTIFHUNG, SMTO_BLOCK, BM_CLICK, SetForegroundWindow, SetWindowPos, ShowWindow, GUITHREADINFO, GW_HWNDPREV, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, TranslateMessage, EVENT_OBJECT_CREATE, EVENT_OBJECT_DESTROY, EVENT_OBJECT_FOCUS, EVENT_OBJECT_NAMECHANGE,
        EVENT_OBJECT_VALUECHANGE, GWL_STYLE, MSG, PM_REMOVE, QS_ALLINPUT, WINEVENT_OUTOFCONTEXT,
    };

    const ES_MULTILINE: isize = 0x4;
    const EM_SETSEL: u32 = 0x00B1;
    const EM_REPLACESEL: u32 = 0x00C2;
    const EM_GETLIMITTEXT: u32 = 0x00D5;
    const WM_GETTEXTLENGTH: u32 = 0x000E;

    /// Whether the element and its window and every window above it, up to the top-level one, are enabled. A control in a disabled
    /// panel, or in the owner of an open modal dialog, still reports its own window enabled; a message would write into it where
    /// a person could not.
    fn enabled_chain(el: &IUIAutomationElement, hwnd: HWND) -> bool {
        if !unsafe { el.CurrentIsEnabled() }.is_ok_and(|b| b.as_bool()) { return false; }
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        let mut h = hwnd;
        loop {
            if !unsafe { IsWindowEnabled(h) }.as_bool() { return false; }
            if h == root { return true; }
            match unsafe { GetParent(h) } {
                Ok(p) if !p.is_invalid() => h = p,
                _ => return true,
            }
        }
    }

    /// The window of a UI Automation element that is one of the classic Win32 controls `accept` names by class, or `Unsupported`.
    fn classic_window(el: &IUIAutomationElement, accept: fn(&str) -> bool) -> Result<HWND, ErrorCode> {
        let hwnd = unsafe { el.CurrentNativeWindowHandle() }.map_err(|_| ErrorCode::Unsupported)?;
        if hwnd.is_invalid() || !unsafe { IsWindow(Some(hwnd)) }.as_bool() { return Err(ErrorCode::Unsupported); }
        let mut class = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut class) };
        if n <= 0 || !accept(&String::from_utf16_lossy(&class[..n as usize])) { return Err(ErrorCode::Unsupported); }
        Ok(hwnd)
    }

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

    std::thread_local! {
        static LAST_UNAVAILABLE: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    fn note_unavailable(detail: impl Into<String>) {
        LAST_UNAVAILABLE.with(|l| *l.borrow_mut() = Some(detail.into()));
    }

    fn take_unavailable_detail() -> Option<String> {
        LAST_UNAVAILABLE.with(|l| l.borrow_mut().take())
    }

    // The error itself is not put in the note (it can carry text another process chose, and the note goes to the agent).
    fn unavailable<E: std::fmt::Display>(_e: E) -> ErrorCode {
        note_unavailable("UI Automation call failed. Run deskhand from the signed-in interactive desktop at the same privilege level as the app.");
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

    /// Whether `pid` is a process that `app` means: it runs an app of that name, and, when `app` is `Name#pid`, it is that pid.
    fn is_instance(app: &str, pid: i32) -> bool {
        let (name, sel) = deskhand_core::split_instance(app);
        sel.is_none_or(|s| i64::from(s) == i64::from(pid)) && process_name(pid).as_deref() == Some(name)
    }

    /// Of the windows (with the pid of the process that owns each) of the processes called `app`'s name, the ones the call means:
    /// all of one process's, or the named process's. A bare name two processes go by is refused (`select_instance`).
    fn of_instance<T>(app: &str, cands: Vec<(T, u32)>) -> Result<Vec<T>, ErrorCode> {
        let pids: Vec<u32> = cands.iter().map(|(_, p)| *p).collect();
        let chosen = deskhand_core::select_instance(app, &pids)?;
        Ok(cands.into_iter().filter(|(_, p)| chosen.is_none_or(|c| c == *p)).map(|(t, _)| t).collect())
    }

    unsafe fn safearray_i32_key(sa: *mut SAFEARRAY) -> Option<String> {
        if sa.is_null() {
            return None;
        }
        let lower = SafeArrayGetLBound(sa, 1).ok()?;
        let upper = SafeArrayGetUBound(sa, 1).ok()?;
        let mut data = std::ptr::null_mut();
        SafeArrayAccessData(sa, &mut data).ok()?;
        let n = (upper - lower + 1).max(0) as usize;
        let nums = std::slice::from_raw_parts(data as *const i32, n);
        let key = nums.iter().map(|n| n.to_string()).collect::<Vec<_>>().join(".");
        let _ = SafeArrayUnaccessData(sa);
        if key.is_empty() { None } else { Some(key) }
    }

    fn runtime_key(el: &IUIAutomationElement) -> Option<String> {
        unsafe {
            let sa = el.GetRuntimeId().ok()?;
            let key = safearray_i32_key(sa);
            if !sa.is_null() {
                let _ = SafeArrayDestroy(sa);
            }
            key
        }
    }

    fn cached_runtime_key(el: &IUIAutomationElement) -> Option<String> {
        unsafe {
            let mut v = el.GetCachedPropertyValue(UIA_RuntimeIdPropertyId).ok()?;
            let key = if v.Anonymous.Anonymous.vt == VARENUM(VT_ARRAY.0 | VT_I4.0) {
                safearray_i32_key(v.Anonymous.Anonymous.Anonymous.parray)
            } else {
                None
            };
            let _ = VariantClear(&mut v);
            key
        }
    }

    fn rect_to_bounds(r: RECT) -> Option<Bounds> {
        // an empty rectangle is what UI Automation says for "no position" (and for off-screen elements)
        let (w, h) = (r.right.checked_sub(r.left)?, r.bottom.checked_sub(r.top)?);
        (w > 0 && h > 0).then(|| Bounds::new(r.left, r.top, w, h))
    }

    const CONNECTION_TIMEOUT_MS: u32 = 2000;
    const TRANSACTION_TIMEOUT_MS: u32 = 3000;
    /// Elements remembered before the cache is emptied (a full read is at most 2,000).
    const MAX_CACHED: usize = 10_000;

    /// Elements read earlier, in two generations. Trimming makes the current one the old one and starts a new one, and a lookup
    /// asks both: reads and actions of different apps now run on different threads (F5), and one thread's trim must not drop an
    /// element another thread read a moment ago and is about to act on.
    #[derive(Default)]
    struct ElementCache {
        cur: HashMap<String, IUIAutomationElement>,
        old: HashMap<String, IUIAutomationElement>,
    }

    struct Bus {
        auto: IUIAutomation,
        cache: Mutex<ElementCache>,
        /// `GetLastInputInfo`'s tick right after our own last `SendInput`: input at that tick is ours, not the person's.
        own_input: Mutex<Option<u32>>,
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
            Ok(Self { auto, cache: Mutex::new(ElementCache::default()), own_input: Mutex::new(None) })
        }

        /// Forget elements read earlier, once there are many. Every element ever seen would otherwise
        /// stay alive (and a stale COM object with it) for as long as the daemon runs. Done only at the
        /// start of a walk, which re-reads from the windows down, so no walk loses what it just read.
        fn trim_cache(&self) {
            let mut c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            if c.cur.len() > MAX_CACHED {
                c.old = std::mem::take(&mut c.cur);
            }
        }

        fn intern(&self, el: &IUIAutomationElement) -> Option<El> {
            let key = runtime_key(el)?;
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).cur.insert(key.clone(), el.clone());
            Some(key)
        }

        fn intern_cached(&self, el: &IUIAutomationElement) -> Option<El> {
            let key = cached_runtime_key(el).or_else(|| runtime_key(el))?;
            self.cache.lock().unwrap_or_else(|p| p.into_inner()).cur.insert(key.clone(), el.clone());
            Some(key)
        }

        fn element(&self, el: &El) -> Option<IUIAutomationElement> {
            let c = self.cache.lock().unwrap_or_else(|p| p.into_inner());
            c.cur.get(el).or_else(|| c.old.get(el)).cloned()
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

        // NOT verified outside CI: `FindAllBuildCache` is exercised only by the `windows-uia` job.
        fn find_windows_cached(&self, app: &str) -> Result<Vec<IUIAutomationElement>, ErrorCode> {
            let root = unsafe { self.auto.GetRootElement() }.map_err(unavailable)?;
            let cond = unsafe { self.auto.ControlViewCondition() }.map_err(unavailable)?;
            let req = unsafe { self.auto.CreateCacheRequest() }.map_err(unavailable)?;
            unsafe {
                req.SetTreeScope(TreeScope_Element).map_err(unavailable)?;
                req.AddProperty(UIA_ProcessIdPropertyId).map_err(unavailable)?;
                req.AddProperty(UIA_ControlTypePropertyId).map_err(unavailable)?;
                req.AddProperty(UIA_RuntimeIdPropertyId).map_err(unavailable)?;
            }
            let arr = unsafe { root.FindAllBuildCache(TreeScope_Children, &cond, &req) }.map_err(unavailable)?;
            let len = unsafe { arr.Length() }.map_err(unavailable)?;
            let name = deskhand_core::split_instance(app).0;
            let mut out = Vec::new();
            for i in 0..len {
                let Ok(el) = (unsafe { arr.GetElement(i) }) else { continue };
                let pid = unsafe { el.CachedProcessId() }.unwrap_or(0);
                if process_name(pid).as_deref() != Some(name) {
                    continue;
                }
                let kind = unsafe { el.CachedControlType() }.map(|id| id.0 as u32).unwrap_or(0);
                if kind == WINDOW {
                    out.push((el, pid.max(0) as u32));
                }
            }
            of_instance(app, out)
        }

        /// A cache request for every property `read_cached_node` reads, over `scope` of the control view.
        fn cache_request(&self, scope: TreeScope) -> Result<IUIAutomationCacheRequest, ErrorCode> {
            let req = unsafe { self.auto.CreateCacheRequest() }.map_err(unavailable)?;
            let cond = unsafe { self.auto.ControlViewCondition() }.map_err(unavailable)?;
            unsafe {
                req.SetTreeScope(scope).map_err(unavailable)?;
                req.SetTreeFilter(&cond).map_err(unavailable)?;
                for prop in CACHED_PROPS {
                    req.AddProperty(prop).map_err(unavailable)?;
                }
            }
            Ok(req)
        }

        // NOT verified outside CI: reads only cached properties, and children from `GetCachedChildren` of a
        // `BuildUpdatedCache` made for this element or one above it (see `Kids`).
        fn read_cached_node(&self, el: &IUIAutomationElement, kids: Kids, depth: usize, walk: &mut CacheWalk) -> Result<Option<CachedTree>, ErrorCode> {
            let trace = walk.trace;
            walk.held += 1;
            let is_offscreen = match unsafe { el.CachedIsOffscreen() } {
                Ok(v) => Some(v.as_bool()),
                Err(_) => None,
            };
            let bounds = unsafe { el.CachedBoundingRectangle() }.ok().and_then(rect_to_bounds);
            let control_type = unsafe { el.CachedControlType() }.map(|id| id.0 as u32).unwrap_or(0);
            let is_multiline = hwnd_is_multiline(control_type, unsafe { el.CachedNativeWindowHandle() }.unwrap_or_default());
            let name = unsafe { el.CachedName() }.ok().map(|b| String::from_utf16_lossy(&b)).unwrap_or_default();
            let is_password = unsafe { el.CachedIsPassword() }.ok().is_some_and(|v| v.as_bool());
            // R2.2: only a window can be modal; the property is read for nothing else
            let is_modal = control_type == WINDOW
                && unsafe {
                    match el.GetCachedPropertyValue(UIA_WindowIsModalPropertyId) {
                        Ok(mut v) => {
                            let b = v.Anonymous.Anonymous.vt == VT_BOOL && v.Anonymous.Anonymous.Anonymous.boolVal.as_bool();
                            let _ = VariantClear(&mut v);
                            b
                        }
                        Err(_) => false,
                    }
                };
            let key = if is_offscreen == Some(true) {
                // Off-screen items are never acted on, so don't bloat the element cache (or fall back to live GetRuntimeId).
                cached_runtime_key(el).unwrap_or_default()
            } else {
                let Some(key) = self.intern_cached(el) else { return Ok(None) };
                key
            };
            // SECURITY: never read ValueValue for a password field.
            let (can_value, value) = if is_password || is_offscreen == Some(true) {
                (false, None)
            } else {
                let has_val = unsafe {
                    match el.GetCachedPropertyValue(UIA_IsValuePatternAvailablePropertyId) {
                        Ok(mut v) => {
                            let b = v.Anonymous.Anonymous.vt == VT_BOOL
                                && v.Anonymous.Anonymous.Anonymous.boolVal.as_bool();
                            let _ = VariantClear(&mut v);
                            b
                        }
                        Err(_) => false,
                    }
                };
                let val = if has_val {
                    unsafe {
                        el.GetCachedPropertyValue(UIA_ValueValuePropertyId).ok().and_then(|mut v| {
                            let s = if v.Anonymous.Anonymous.vt == VT_BSTR {
                                Some(String::from_utf16_lossy(&v.Anonymous.Anonymous.Anonymous.bstrVal))
                            } else {
                                None
                            };
                            let _ = VariantClear(&mut v);
                            s
                        })
                    }
                } else {
                    None
                };
                (has_val, val)
            };
            let mut children = Vec::new();
            let mut child_count = 0usize;
            let reads_below = crate::model::cache_reads_below(is_offscreen, control_type);
            if reads_below {
                walk.seen += 1;
            }
            if reads_below {
                // Nothing below an off-screen element is ever fetched (a header excepted): the cost of a cached read follows what is on
                // screen, not the length of a list (a subtree request fetched every cell of every row, ~0.5 ms each
                // on the CI WinForms list, and lost to the per-node walk from 1,000 rows).
                let (holder, below) = match kids {
                    Kids::InSubtree => (el.clone(), Kids::InSubtree),
                    Kids::Cached => (el.clone(), Kids::Fetch),
                    Kids::Fetch => {
                        let small = small_subtree(control_type);
                        walk.calls += 1;
                        let req = if small { &walk.subtree } else { &walk.children };
                        let h = unsafe { el.BuildUpdatedCache(req) }.map_err(|e| {
                            if trace { eprintln!("cache-trace[windows]: BuildUpdatedCache failed depth={depth} ct={control_type}: {e}"); }
                            unavailable(e)
                        })?;
                        (h, if small { Kids::InSubtree } else { Kids::Fetch })
                    }
                };
                match unsafe { holder.GetCachedChildren() } {
                    Ok(kids) => {
                        let n = unsafe { kids.Length() }.map_err(|e| {
                            if trace { eprintln!("cache-trace[windows]: kids.Length failed depth={depth} ct={control_type}: {e}"); }
                            unavailable(e)
                        })?.max(0) as usize;
                        child_count = n;
                        if depth < MAX_DEPTH {
                            let mut cut = false;
                            for i in 0..n as i32 {
                                // A hostile or huge app must not make us hold an unbounded tree: past the limits the read is
                                // cut, not abandoned (the per-node walk would pay for it all again), and the parent keeps its
                                // real count so the model reports what was left out.
                                if walk.seen >= crate::model::MAX_CACHE_ITEMS || walk.held >= MAX_CACHE_HELD {
                                    if trace { eprintln!("cache-trace[windows]: cut at on-screen={} held={}", walk.seen, walk.held); }
                                    cut = true;
                                    break;
                                }
                                let child = unsafe { kids.GetElement(i) }.map_err(|e| {
                                    if trace { eprintln!("cache-trace[windows]: kids.GetElement({i}) failed depth={depth} ct={control_type}: {e}"); }
                                    unavailable(e)
                                })?;
                                if let Some(node) = self.read_cached_node(&child, below, depth + 1, walk)? {
                                    children.push(node);
                                }
                            }
                            if !cut {
                                child_count = children.len();
                            }
                        }
                    }
                    // A leaf: UI Automation answers S_OK with a NULL array, which windows-rs turns into an error
                    // whose code is S_OK. It has no children; treating it as a failure threw the whole snapshot
                    // away and paid for the per-node walk on top (the cached read measured ~2x slower in CI).
                    Err(e) if is_null_result(&e) => {}
                    Err(e) => {
                        if trace { eprintln!("cache-trace[windows]: GetCachedChildren failed depth={depth} ct={control_type} seen={}: {e}", walk.seen); }
                        return Err(unavailable(e));
                    }
                }
            }
            Ok(Some(CachedTree {
                el: key,
                name,
                control_type,
                is_offscreen,
                bounds,
                is_password,
                is_multiline,
                is_modal,
                can_value,
                value,
                children,
                child_count,
                cache_calls: 0,
            }))
        }
    }

    /// Every property `read_cached_node` reads.
    const CACHED_PROPS: [UIA_PROPERTY_ID; 10] = [
        UIA_RuntimeIdPropertyId,
        UIA_ControlTypePropertyId,
        UIA_NamePropertyId,
        UIA_BoundingRectanglePropertyId,
        UIA_IsPasswordPropertyId,
        UIA_IsOffscreenPropertyId,
        UIA_NativeWindowHandlePropertyId,
        UIA_IsValuePatternAvailablePropertyId,
        UIA_ValueValuePropertyId,
        UIA_WindowIsModalPropertyId,
    ];

    /// Where an element's children come from in a cached read.
    #[derive(Clone, Copy)]
    enum Kids {
        /// Its own cached children, and theirs, all the way down (it came from a `Subtree` request).
        InSubtree,
        /// Its own cached children; theirs still have to be fetched (the window, from an `Element | Children` request).
        Cached,
        /// One `BuildUpdatedCache` for this element: `Subtree` when `small_subtree`, else `Children`.
        Fetch,
    }

    /// One cached read of a window: its two requests and what it has spent.
    /// Most elements one cached read holds in all, off-screen ones included (they have no children read below them);
    /// `MAX_CACHE_ITEMS` bounds the ones on screen. Past either the read is cut (R5.3).
    const MAX_CACHE_HELD: usize = 200_000;

    struct CacheWalk {
        children: IUIAutomationCacheRequest,
        subtree: IUIAutomationCacheRequest,
        /// Elements read whose children are read too (on screen, or a header).
        seen: usize,
        /// Every element read.
        held: usize,
        calls: u64,
        trace: bool,
    }

    /// Controls whose whole subtree is small (a row's cells, a button's label, a header's items): one `Subtree` request
    /// reads all of it. Anything that can hold a long list or a closed menu (windows, panes, groups, lists, trees, tree
    /// items, combo boxes, menus) is read a level at a time, so that nothing below an off-screen element is fetched.
    fn small_subtree(control: u32) -> bool {
        matches!(
            control,
            roles::LIST_ITEM
                | roles::DATA_ITEM
                | roles::BUTTON
                | roles::TEXT
                | roles::IMAGE
                | roles::HYPERLINK
                | roles::CHECKBOX
                | roles::RADIO_BUTTON
                | roles::EDIT
                | roles::HEADER
                | roles::HEADER_ITEM
                | roles::SCROLL_BAR
                | roles::SLIDER
        )
    }

    /// A COM call that answered S_OK with a NULL out-pointer: windows-rs reports it as an error whose code is S_OK.
    /// `GetCachedChildren` answers that way for an element with no children.
    fn is_null_result(e: &windows::core::Error) -> bool {
        e.code().is_ok()
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn a_null_out_pointer_is_told_apart_from_a_failure() {
            // what windows-rs returns for S_OK + NULL (`Type::from_abi` on a null interface pointer)
            assert!(super::is_null_result(&windows::core::Error::empty()));
            assert!(!super::is_null_result(&windows::core::Error::from_hresult(windows::Win32::Foundation::E_FAIL)));
        }

        /// Diagnostic for R5.3, not a check: times `BuildUpdatedCache` variants on one live window so the cost of the
        /// cache request can be told apart from the walk. `ci/windows-uia-test.ps1` runs it against the large-list
        /// fixture; the owner can run it on a desktop with `DESKHAND_TIMING_APP=<process name> cargo test -p
        /// deskhand-platform-windows --lib -- --ignored cache_request_variants --nocapture`.
        #[test]
        #[ignore]
        fn cache_request_variants() {
            use super::*;
            use windows::Win32::Foundation::VARIANT_FALSE;
            use windows::Win32::UI::Accessibility::{AutomationElementMode_None, IUIAutomationCondition, IUIAutomationTreeWalker};
            let Ok(app) = std::env::var("DESKHAND_TIMING_APP") else { return };
            let bus = Bus::connect().expect("UI Automation");
            let w = bus.find_windows_cached(&app).expect("windows").into_iter().next().expect("a window of the app");
            let auto = &bus.auto;
            let view = unsafe { auto.ControlViewCondition() }.unwrap();
            let on_screen: IUIAutomationCondition = unsafe {
                let mut v = VARIANT::default();
                (*v.Anonymous.Anonymous).vt = VT_BOOL;
                (*v.Anonymous.Anonymous).Anonymous.boolVal = VARIANT_FALSE;
                let c = auto.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &v).unwrap();
                auto.CreateAndCondition(&view, &c).unwrap()
            };
            fn count(el: &IUIAutomationElement) -> usize {
                let mut n = 1;
                if let Ok(kids) = unsafe { el.GetCachedChildren() } {
                    for i in 0..unsafe { kids.Length() }.unwrap_or(0) {
                        if let Ok(k) = unsafe { kids.GetElement(i) } { n += count(&k); }
                    }
                }
                n
            }
            let all = [
                UIA_RuntimeIdPropertyId, UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_BoundingRectanglePropertyId,
                UIA_IsPasswordPropertyId, UIA_IsOffscreenPropertyId, UIA_NativeWindowHandlePropertyId,
                UIA_IsValuePatternAvailablePropertyId, UIA_ValueValuePropertyId,
            ];
            let five = [UIA_RuntimeIdPropertyId, UIA_ControlTypePropertyId, UIA_NamePropertyId, UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId];
            let two = [UIA_ControlTypePropertyId, UIA_IsOffscreenPropertyId];
            let run = |label: &str, props: &[UIA_PROPERTY_ID], cond: &IUIAutomationCondition, none: bool| {
                let req = unsafe { auto.CreateCacheRequest() }.unwrap();
                unsafe {
                    req.SetTreeScope(TreeScope_Subtree).unwrap();
                    req.SetTreeFilter(cond).unwrap();
                    for p in props { req.AddProperty(*p).unwrap(); }
                    if none { req.SetAutomationElementMode(AutomationElementMode_None).unwrap(); }
                }
                let mut ms = Vec::new();
                let mut n = 0;
                for _ in 0..5 {
                    let t = std::time::Instant::now();
                    let c = unsafe { w.BuildUpdatedCache(&req) }.unwrap();
                    ms.push(t.elapsed().as_secs_f64() * 1000.0);
                    n = count(&c);
                }
                ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
                println!("uia-variant: {label:<34} median={:>8.1} ms  elements={n}", ms[2]);
            };
            run("9 props, control view", &all, &view, false);
            run("9 props, control view, mode none", &all, &view, true);
            run("5 props, control view", &five, &view, false);
            run("5 props, control view, mode none", &five, &view, true);
            run("2 props, control view, mode none", &two, &view, true);
            run("9 props, on-screen only", &all, &on_screen, false);
            run("5 props, on-screen only, mode none", &five, &on_screen, true);
            // the per-node baseline: every control-view child of every element, one property read each
            let walker = unsafe { auto.ControlViewWalker() }.unwrap();
            fn walk(wk: &IUIAutomationTreeWalker, el: &IUIAutomationElement, n: &mut usize) {
                *n += 1;
                if unsafe { el.CurrentIsOffscreen() }.is_ok_and(|v| v.as_bool()) { return; }
                let mut c = unsafe { wk.GetFirstChildElement(el) }.ok();
                while let Some(k) = c {
                    walk(wk, &k, n);
                    c = unsafe { wk.GetNextSiblingElement(&k) }.ok();
                }
            }
            let mut ms = Vec::new();
            let mut n = 0;
            for _ in 0..5 {
                n = 0;
                let t = std::time::Instant::now();
                walk(&walker, &w, &mut n);
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
            }
            ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("uia-variant: {:<34} median={:>8.1} ms  elements={n}", "live walk, IsOffscreen each", ms[2]);
            let mut ms = Vec::new();
            let mut calls = 0;
            for _ in 0..5 {
                let t = std::time::Instant::now();
                let trees = bus.cached_windows(&app).expect("cached read");
                ms.push(t.elapsed().as_secs_f64() * 1000.0);
                calls = trees.iter().map(|t| t.cache_calls).sum::<u64>();
            }
            ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!("uia-variant: {:<34} median={:>8.1} ms  calls={calls}", "cached_windows (level walk)", ms[2]);
        }
    }

    fn hwnd_is_multiline(control: u32, hwnd: HWND) -> bool {
        if control == roles::DOCUMENT {
            return true;
        }
        if control != roles::EDIT {
            return false;
        }
        if hwnd.is_invalid() {
            return false;
        }
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        style & ES_MULTILINE != 0
    }

    fn multiline(el: &IUIAutomationElement) -> bool {
        hwnd_is_multiline(control_id(el), unsafe { el.CurrentNativeWindowHandle() }.unwrap_or_default())
    }

    impl Uia for Bus {
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> {
            self.trim_cache();
            let name = deskhand_core::split_instance(app).0;
            let mut found = vec![];
            for el in self.root_children() {
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if process_name(pid).as_deref() != Some(name) {
                    continue;
                }
                // Top-level windows only. A pane that happens to share the process (the
                // desktop's own bits) is not an app window.
                let kind = control_id(&el);
                if kind != WINDOW {
                    continue;
                }
                found.push((el, pid.max(0) as u32));
            }
            // `Name#pid` is one process's windows; a bare name that two processes go by is refused, not merged
            let mut out = vec![];
            for el in of_instance(app, found)? {
                if let Some(key) = self.intern(&el) {
                    out.push(key);
                }
            }
            Ok(out)
        }

        fn use_cache(&self) -> bool { !super::cache_disabled() }

        // NOT verified outside CI: UI Automation `CacheRequest` (`FindAllBuildCache` +
        // `BuildUpdatedCache`) is exercised only by the `windows-uia` job.
        fn cached_windows(&self, app: &str) -> Result<Vec<CachedTree>, ErrorCode> {
            if super::cache_disabled() {
                return Err(ErrorCode::Unsupported);
            }
            let trace = std::env::var_os("DESKHAND_CACHE_TRACE").is_some();
            let t0 = std::time::Instant::now();
            self.trim_cache();
            let windows = self.find_windows_cached(app).inspect_err(|e| {
                if trace { eprintln!("cache-trace[windows]: find_windows_cached failed: {e:?}"); }
            })?;
            let t_find = t0.elapsed();
            if windows.is_empty() {
                return Ok(Vec::new());
            }
            let root = self.cache_request(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
            let mut walk = CacheWalk {
                children: self.cache_request(TreeScope_Children)?,
                subtree: self.cache_request(TreeScope_Subtree)?,
                seen: 0,
                held: 0,
                calls: 0,
                trace,
            };
            let mut out = Vec::with_capacity(windows.len());
            for w in windows {
                let tb = std::time::Instant::now();
                let before = walk.calls;
                walk.calls += 1;
                let cached = unsafe { w.BuildUpdatedCache(&root) }.map_err(|e| {
                    if trace { eprintln!("cache-trace[windows]: BuildUpdatedCache failed after {:?}: {e}", tb.elapsed()); }
                    unavailable(e)
                })?;
                let node = self.read_cached_node(&cached, Kids::Cached, 1, &mut walk)?;
                if trace { eprintln!("cache-trace[windows]: find={t_find:?} read={:?} calls={} seen={}", tb.elapsed(), walk.calls - before, walk.seen); }
                if let Some(mut tree) = node {
                    tree.cache_calls = walk.calls - before;
                    out.push(tree);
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

        fn processes(&self) -> Result<Vec<(String, u32)>, ErrorCode> {
            let mut procs: Vec<(String, u32)> = Vec::new();
            for el in self.root_children() {
                if control_id(&el) != WINDOW {
                    continue;
                }
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if let Some(name) = process_name(pid) {
                    let pid = pid as u32;
                    if !procs.iter().any(|(_, p)| *p == pid) {
                        procs.push((name, pid));
                    }
                }
            }
            procs.sort();
            Ok(procs)
        }

        fn foreground_pid(&self) -> Option<u32> {
            unsafe {
                let hwnd = GetForegroundWindow();
                if hwnd.0.is_null() {
                    return None;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                (pid != 0).then_some(pid)
            }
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
            rect_to_bounds(r)
        }

        fn is_password(&self, el: &El) -> bool {
            self.element(el).and_then(|el| unsafe { el.CurrentIsPassword() }.ok()).is_some_and(|v| v.as_bool())
        }

        fn is_multiline(&self, el: &El) -> bool {
            self.element(el).is_some_and(|el| multiline(&el))
        }

        // NOT verified outside CI: `WindowPattern.IsModal` of a live element (the per-node fallback of the cached read).
        fn is_modal(&self, el: &El) -> bool {
            self.element(el)
                .and_then(|el| unsafe { el.GetCurrentPatternAs::<IUIAutomationWindowPattern>(UIA_WindowPatternId) }.ok())
                .and_then(|w| unsafe { w.CurrentIsModal() }.ok())
                .is_some_and(|b| b.as_bool())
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

        // NOT verified in CI (it needs another app in front of a classic control): checked on a real desktop, see
        // docs/manual-tests.md "Manual checks: background focus".
        //
        // Two messages, `EM_SETSEL` then `EM_REPLACESEL`, each sent with a two second limit so a hung app cannot hold the caller (a
        // hung app is skipped at once by `SMTO_ABORTIFHUNG`). Accepted risk: a message that timed out can still arrive late, after the
        // caller has fallen back to the pattern, so a slow (not hung) window may take the text twice; the caller reads the value back
        // and answers `verify_failed` for a value it did not ask for, rather than claim it. Not made under the hub lock for a press,
        // a value write or an append (`uses_front` is false for them: they run on their own app's lane); typing at the caret uses the
        // front lane, so a hung window can hold the other front users for up to four seconds.
        fn replace_text_quiet(&self, el: &El, start: usize, len: Option<usize>, text: &str) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let hwnd = classic_window(&el, crate::input::quiet_edit_class)?;
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
            if !crate::input::quiet_edit_allowed(style, text, enabled_chain(&el, hwnd)) {
                return Err(ErrorCode::Unsupported); // a message would write where the pattern refuses (or into a password)
            }
            // `EM_REPLACESEL` obeys the edit's text limit (and cuts the text, with the old text selected: lost); `WM_SETTEXT`, which the
            // pattern's proxy sends, does not. A write that would not fit goes through the pattern.
            let mut current = 0usize;
            let mut limit = 0usize;
            let sent = unsafe { SendMessageTimeoutW(hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, Some(&mut current)) };
            let asked = unsafe { SendMessageTimeoutW(hwnd, EM_GETLIMITTEXT, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, Some(&mut limit)) };
            if sent.0 == 0 || asked.0 == 0 || limit == 0 { return Err(ErrorCode::Unsupported); }
            if !crate::input::fits_edit_limit(current, start, len, text.encode_utf16().count(), limit) { return Err(ErrorCode::Unsupported); }
            let end = match len { Some(l) => LPARAM((start + l) as isize), None => LPARAM(-1) };
            let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
            let mut result = 0usize;
            let select = unsafe { SendMessageTimeoutW(hwnd, EM_SETSEL, WPARAM(start), end, SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, Some(&mut result)) };
            if select.0 == 0 { return Err(ErrorCode::Unavailable); }
            // wParam TRUE: the edit stays undoable, and the caret ends after the text
            let replace = unsafe { SendMessageTimeoutW(hwnd, EM_REPLACESEL, WPARAM(1), LPARAM(wide.as_ptr() as isize), SMTO_ABORTIFHUNG | SMTO_BLOCK, 2000, Some(&mut result)) };
            if replace.0 == 0 { Err(ErrorCode::Unavailable) } else { Ok(()) }
        }

        fn click_quiet(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let hwnd = classic_window(&el, crate::input::quiet_button_class)?;
            let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
            if !crate::input::quiet_click_allowed(style, enabled_chain(&el, hwnd)) { return Err(ErrorCode::Unsupported); }
            // posted, not sent: a click handler that opens a dialog must not hold this call
            unsafe { PostMessageW(Some(hwnd), BM_CLICK, WPARAM(0), LPARAM(0)) }.map_err(|_| ErrorCode::Unavailable)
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

        // ---- input beyond the tree ----------------------------------------------------------------
        // NOT verified outside CI: these wire calls are exercised only by mocks here; the `windows-uia`
        // job's real session runs the ones it can without disturbing the runner (see ci/).

        fn scroll_into_view(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let p: IUIAutomationScrollItemPattern = unsafe { el.GetCurrentPatternAs(UIA_ScrollItemPatternId) }.map_err(|_| ErrorCode::Unsupported)?;
            unsafe { p.ScrollIntoView() }.map_err(unavailable)
        }

        fn set_focus(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            // an element that cannot take the focus fails here (UIA_E_NOTSUPPORTED), which is "unsupported"
            unsafe { el.SetFocus() }.map_err(|_| ErrorCode::Unsupported)
        }

        fn has_focus(&self, el: &El) -> Option<bool> {
            unsafe { self.element(el)?.CurrentHasKeyboardFocus() }.ok().map(|b| b.as_bool())
        }

        fn expand(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let p: IUIAutomationExpandCollapsePattern = unsafe { el.GetCurrentPatternAs(UIA_ExpandCollapsePatternId) }.map_err(|_| ErrorCode::Unsupported)?;
            unsafe { p.Expand() }.map_err(unavailable)
        }

        fn is_expanded(&self, el: &El) -> Option<bool> {
            let p: IUIAutomationExpandCollapsePattern = unsafe { self.element(el)?.GetCurrentPatternAs(UIA_ExpandCollapsePatternId) }.ok()?;
            Some(unsafe { p.CurrentExpandCollapseState() }.ok()? == ExpandCollapseState_Expanded)
        }

        fn range(&self, el: &El) -> Option<RangeInfo> {
            let p: IUIAutomationRangeValuePattern = unsafe { self.element(el)?.GetCurrentPatternAs(UIA_RangeValuePatternId) }.ok()?;
            unsafe {
                Some(RangeInfo {
                    value: p.CurrentValue().ok()?,
                    min: p.CurrentMinimum().ok()?,
                    max: p.CurrentMaximum().ok()?,
                    small_change: p.CurrentSmallChange().ok()?,
                    read_only: p.CurrentIsReadOnly().ok()?.as_bool(),
                })
            }
        }

        fn set_range(&self, el: &El, value: f64) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let p: IUIAutomationRangeValuePattern = unsafe { el.GetCurrentPatternAs(UIA_RangeValuePatternId) }.map_err(|_| ErrorCode::Unsupported)?;
            unsafe { p.SetValue(value) }.map_err(unavailable)
        }

        fn selection(&self, el: &El) -> Option<(usize, usize)> {
            let tp: IUIAutomationTextPattern = unsafe { self.element(el)?.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
            unsafe {
                let sel = tp.GetSelection().ok()?;
                if sel.Length().ok()? < 1 { return None; }
                let r = sel.GetElement(0).ok()?;
                // UTF-16 units from the start of the document to the start of the selection, and in the selection
                let head = tp.DocumentRange().ok()?.Clone().ok()?;
                head.MoveEndpointByRange(TextPatternRangeEndpoint_End, &r, TextPatternRangeEndpoint_Start).ok()?;
                Some((head.GetText(-1).ok()?.len(), r.GetText(-1).ok()?.len()))
            }
        }

        fn select_text(&self, el: &El, start: usize, len: usize) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let tp: IUIAutomationTextPattern = unsafe { el.GetCurrentPatternAs(UIA_TextPatternId) }.map_err(|_| ErrorCode::Unsupported)?;
            let (start, len) = (i32::try_from(start).map_err(|_| ErrorCode::InvalidInput)?, i32::try_from(len).map_err(|_| ErrorCode::InvalidInput)?);
            unsafe {
                let doc: IUIAutomationTextRange = tp.DocumentRange().map_err(unavailable)?;
                // an empty range at the start of the document, then walked to `start`, then widened by `len`
                let r = doc.Clone().map_err(unavailable)?;
                r.MoveEndpointByRange(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_Start).map_err(unavailable)?;
                // a range that cannot be walked as far as asked is not the range asked for: refuse, select nothing
                if r.MoveEndpointByUnit(TextPatternRangeEndpoint_Start, TextUnit_Character, start).map_err(unavailable)? != start { return Err(ErrorCode::InvalidInput); }
                if r.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, len).map_err(unavailable)? != len { return Err(ErrorCode::InvalidInput); }
                r.Select().map_err(unavailable)
            }
        }

        fn selected_text(&self, el: &El) -> Option<String> {
            let tp: IUIAutomationTextPattern = unsafe { self.element(el)?.GetCurrentPatternAs(UIA_TextPatternId) }.ok()?;
            unsafe {
                let sel = tp.GetSelection().ok()?;
                if sel.Length().ok()? < 1 { return None; }
                Some(String::from_utf16_lossy(&sel.GetElement(0).ok()?.GetText(-1).ok()?))
            }
        }

        fn focused(&self, app: &str) -> Option<El> {
            // a bare name that two processes go by is refused here as everywhere (the system focus would otherwise pick one
            // for the caller), and `Name#pid` must be a process that exists
            if self.windows(app).is_err() { return None; }
            // the system-wide focus, when it is the app's (that is the foreground app's control)
            if let Ok(el) = unsafe { self.auto.GetFocusedElement() } {
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if is_instance(app, pid) { return self.intern(&el); }
            }
            // an app in the background keeps its own focus: the focus window of its window's UI thread
            for w in self.windows(app).ok()? {
                let hwnd = unsafe { self.element(&w)?.CurrentNativeWindowHandle() }.ok()?;
                if hwnd.is_invalid() { continue; }
                let mut info = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
                let thread = unsafe { GetWindowThreadProcessId(hwnd, None) };
                if unsafe { GetGUIThreadInfo(thread, &mut info) }.is_err() || info.hwndFocus.is_invalid() { continue; }
                let Ok(el) = (unsafe { self.auto.ElementFromHandle(info.hwndFocus) }) else { continue };
                let pid = unsafe { el.CurrentProcessId() }.unwrap_or(0);
                if is_instance(app, pid) { return self.intern(&el); }
            }
            None
        }

        fn idle_secs(&self) -> Option<f64> {
            let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
            if !unsafe { GetLastInputInfo(&mut info) }.as_bool() { return None; }
            let own = *self.own_input.lock().unwrap_or_else(|p| p.into_inner());
            human_idle_ms(unsafe { GetTickCount() }, info.dwTime, own).map(|ms| ms as f64 / 1000.0)
        }

        fn send_keys(&self, events: &[KeyEvent]) -> Result<(), ErrorCode> {
            let inputs: Vec<INPUT> = events.iter().map(|e| {
                let (vk, scan, mut flags) = match e.code {
                    KeyCode::Vk(v) => (v, 0, KEYBD_EVENT_FLAGS(0)),
                    KeyCode::Unit(u) => (0, u, KEYEVENTF_UNICODE),
                };
                if e.extended { flags |= KEYEVENTF_EXTENDEDKEY; }
                if e.up { flags |= KEYEVENTF_KEYUP; }
                INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
            }).collect();
            // one call, so nothing of the person's is interleaved with the chord; it returns how many went in
            let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
            // what Windows now calls the last input is ours: remember it, so it is not mistaken for the person's
            let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
            if unsafe { GetLastInputInfo(&mut info) }.as_bool() { *self.own_input.lock().unwrap_or_else(|p| p.into_inner()) = Some(info.dwTime); }
            if sent as usize == inputs.len() {
                Ok(())
            } else {
                note_unavailable("input was blocked by Windows (UIPI): the target window may be elevated or on another desktop. Run deskhand at the same privilege level.");
                Err(ErrorCode::Unavailable) // blocked: another thread's input, or an elevated target
            }
        }

        fn activate_window(&self, el: &El) -> Result<(), ErrorCode> {
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let hwnd = unsafe { el.CurrentNativeWindowHandle() }.map_err(unavailable)?;
            if hwnd.is_invalid() { return Err(ErrorCode::Unsupported); }
            unsafe {
                if IsIconic(hwnd).as_bool() { let _ = ShowWindow(hwnd, SW_RESTORE); }
                // Windows refuses this unless we were the last to receive input (the foreground lock); the
                // caller reads the foreground window afterwards, so the answer is not needed here
                let _ = SetForegroundWindow(hwnd);
            }
            Ok(())
        }

        // NOT verified outside CI: the window patterns and `SetWindowPos` are exercised only by the `windows-uia` job.
        fn window_facts(&self, el: &El) -> Option<WindowFacts> {
            let el = self.element(el)?;
            let w: IUIAutomationWindowPattern = unsafe { el.GetCurrentPatternAs(UIA_WindowPatternId) }.ok()?;
            let (can_move, can_resize) = match unsafe { el.GetCurrentPatternAs::<IUIAutomationTransformPattern>(UIA_TransformPatternId) } {
                Ok(t) => (unsafe { t.CurrentCanMove() }.map(|b| b.as_bool()).unwrap_or(false), unsafe { t.CurrentCanResize() }.map(|b| b.as_bool()).unwrap_or(false)),
                Err(_) => (false, false),
            };
            let (mut top, mut foreground) = (false, false);
            if let Ok(hwnd) = unsafe { el.CurrentNativeWindowHandle() } {
                if !hwnd.is_invalid() {
                    foreground = unsafe { GetForegroundWindow() } == hwnd;
                    // the topmost of its process's windows: no visible, un-minimized window of the same process is above it
                    let mut pid = 0u32;
                    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                    top = true;
                    let mut above = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok();
                    while let Some(h) = above.filter(|h| !h.is_invalid()) {
                        let mut other = 0u32;
                        unsafe { GetWindowThreadProcessId(h, Some(&mut other)) };
                        if other == pid && unsafe { IsWindowVisible(h) }.as_bool() && !unsafe { IsIconic(h) }.as_bool() { top = false; break; }
                        above = unsafe { GetWindow(h, GW_HWNDPREV) }.ok();
                    }
                }
            }
            Some(WindowFacts {
                minimized: unsafe { w.CurrentWindowVisualState() }.map(|s| s == WindowVisualState_Minimized).unwrap_or(false),
                can_minimize: unsafe { w.CurrentCanMinimize() }.map(|b| b.as_bool()).unwrap_or(false),
                can_move,
                can_resize,
                top,
                foreground,
            })
        }

        // NOT verified outside CI (see `window_facts`).
        fn window_write(&self, el: &El, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> {
            use deskhand_core::WindowOp as W;
            let el = self.element(el).ok_or(ErrorCode::NotFound)?;
            let pattern = || -> Result<IUIAutomationWindowPattern, ErrorCode> { unsafe { el.GetCurrentPatternAs(UIA_WindowPatternId) }.map_err(|_| ErrorCode::Unsupported) };
            let transform = || -> Result<IUIAutomationTransformPattern, ErrorCode> { unsafe { el.GetCurrentPatternAs(UIA_TransformPatternId) }.map_err(|_| ErrorCode::Unsupported) };
            match *op {
                W::Minimize => unsafe { pattern()?.SetWindowVisualState(WindowVisualState_Minimized) }.map_err(unavailable),
                W::Restore => unsafe { pattern()?.SetWindowVisualState(WindowVisualState_Normal) }.map_err(unavailable),
                W::Close => unsafe { pattern()?.Close() }.map_err(unavailable),
                W::Move { x, y } => unsafe { transform()?.Move(f64::from(x), f64::from(y)) }.map_err(unavailable),
                W::Resize { w, h } => unsafe { transform()?.Resize(f64::from(w), f64::from(h)) }.map_err(unavailable),
                W::Raise => {
                    // z-order only: `SWP_NOACTIVATE` keeps the window from taking the foreground, and no input is sent
                    let hwnd = unsafe { el.CurrentNativeWindowHandle() }.map_err(unavailable)?;
                    if hwnd.is_invalid() { return Err(ErrorCode::Unsupported); }
                    unsafe { SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }.map_err(unavailable)
                }
                W::Fullscreen | W::ExitFullscreen => Err(ErrorCode::Unsupported),
            }
        }

        fn spawn(&self, program: &str) -> Result<u32, ErrorCode> {
            // `CreateProcess` through std: a bare name is looked for in the system folders and `PATH`, never
            // in the current directory, and no shell is involved (the name was validated by `launch_name`)
            let child = std::process::Command::new(program)
                .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { ErrorCode::NotFound } else { ErrorCode::Unavailable })?;
            Ok(child.id())
        }

        fn foreground(&self) -> Option<String> {
            self.foreground_window().map(|(name, _)| name)
        }

        fn foreground_window(&self) -> Option<(String, u64)> {
            unsafe {
                let hwnd = GetForegroundWindow();
                if hwnd.0.is_null() {
                    return None;
                }
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                Some((process_name(pid as i32)?, hwnd.0 as usize as u64))
            }
        }

        /// `SetForegroundWindow` and nothing else (R5.2): the call Windows documents for this, which it grants only to a
        /// process that is the foreground process, was started by it, received the last input event, and so on. Not
        /// `AttachThreadInput`, not a synthetic key to win the foreground lock, not `SPI_SETFOREGROUNDLOCKTIMEOUT`, and
        /// no `ShowWindow`: a window that is minimised was not the front. The result of the call is not the answer
        /// (it can say yes and the lock still flash the taskbar instead): the caller reads the foreground afterwards.
        fn set_foreground(&self, handle: u64, app: &str) -> Result<(), ErrorCode> {
            let hwnd = HWND(handle as usize as *mut std::ffi::c_void);
            unsafe {
                if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                    return Err(ErrorCode::NotFound);
                }
                // a window number can be reused after its window closed: it must still be the app's, or nothing is touched
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if process_name(pid as i32).as_deref() != Some(app) { return Err(ErrorCode::NotFound); }
                if SetForegroundWindow(hwnd).as_bool() { Ok(()) } else { Err(ErrorCode::Unavailable) }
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
            if is_instance(app, pid) && control_id(&el) == WINDOW {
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
            let b = Arc::new(Bus::connect().map_err(|_e| {
                note_unavailable("UI Automation is unavailable. Run deskhand from the signed-in interactive desktop.");
                ErrorCode::Unavailable
            })?);
            *g = Some(Arc::clone(&b));
            Ok(b)
        }
    }

    /// The main window of `app` as a window handle: the largest of its visible, not minimised top-level windows (the first, which is
    /// the front-most, when equal), or when it has none of those, any of its windows (the caller then learns why it cannot be pictured).
    fn main_window(auto: &IUIAutomation, app: &str) -> Option<HWND> {
        let (mut best, mut any): (Option<(i64, HWND)>, Option<HWND>) = (None, None);
        for w in top_windows(auto, app) {
            let Ok(h) = (unsafe { w.CurrentNativeWindowHandle() }) else { continue };
            if h.is_invalid() { continue; }
            any.get_or_insert(h);
            if !unsafe { IsWindowVisible(h) }.as_bool() || unsafe { IsIconic(h) }.as_bool() { continue; }
            let mut rc = RECT::default();
            if unsafe { GetWindowRect(h, &mut rc) }.is_err() { continue; }
            let area = i64::from(rc.right - rc.left) * i64::from(rc.bottom - rc.top);
            if best.is_none_or(|(a, _)| area > a) { best = Some((area, h)); }
        }
        best.map(|(_, h)| h).or(any)
    }

    /// The picture of an app's main window, for `ocr`.
    struct WindowCapture(LazyBus);

    impl deskhand_core::ocr::shot::WindowPicture for WindowCapture {
        fn capture(&self, app: &str) -> Result<deskhand_core::ocr::shot::Shot, deskhand_core::ocr::shot::Failure> {
            let bus = self.0.bus()?;
            let hwnd = main_window(&bus.auto, app).ok_or(ErrorCode::NotFound)?;
            crate::ocr::winrt::capture(hwnd)
        }
    }

    /// `Windows.Media.Ocr`.
    struct WindowsOcr;

    impl deskhand_core::ocr::shot::Recognizer for WindowsOcr {
        fn check(&self) -> Result<(), deskhand_core::ocr::shot::Failure> { crate::ocr::winrt::check() }
        fn recognize(&self, shot: &deskhand_core::ocr::shot::Shot) -> Result<Vec<deskhand_core::ocr::Observation>, deskhand_core::ocr::shot::Failure> { crate::ocr::winrt::recognize(shot) }
    }

    impl Uia for LazyBus {
        // `CUIAutomation` is the free-threaded object and the element cache is behind a lock, so apps are read and acted on from
        // several threads at once; each thread joins the multithreaded apartment first (`ensure_com` is per thread).
        fn concurrent(&self) -> bool { true }
        fn enter_thread(&self) { ensure_com(); }
        fn ocr_provider(&self) -> Option<Box<dyn deskhand_core::PixelProvider>> {
            Some(Box::new(deskhand_core::ocr::shot::ShotOcr::new(Arc::new(WindowCapture(self.clone())), Arc::new(WindowsOcr))))
        }
        fn use_cache(&self) -> bool { !super::cache_disabled() }
        fn windows(&self, app: &str) -> Result<Vec<El>, ErrorCode> { self.bus()?.windows(app) }
        fn cached_windows(&self, app: &str) -> Result<Vec<CachedTree>, ErrorCode> { self.bus()?.cached_windows(app) }
        fn app_names(&self) -> Result<Vec<String>, ErrorCode> { self.bus()?.app_names() }
        fn processes(&self) -> Result<Vec<(String, u32)>, ErrorCode> { self.bus()?.processes() }
        fn foreground_pid(&self) -> Option<u32> { self.bus().ok()?.foreground_pid() }
        fn name(&self, el: &El) -> Option<String> { self.bus().ok()?.name(el) }
        fn control_type(&self, el: &El) -> u32 { self.bus().map(|b| b.control_type(el)).unwrap_or(0) }
        fn is_offscreen(&self, el: &El) -> Option<bool> { self.bus().ok()?.is_offscreen(el) }
        fn bounds(&self, el: &El) -> Option<Bounds> { self.bus().ok()?.bounds(el) }
        fn is_password(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.is_password(el)) }
        fn is_multiline(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.is_multiline(el)) }
        fn is_modal(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.is_modal(el)) }
        fn children(&self, el: &El) -> Result<Vec<El>, ErrorCode> { self.bus()?.children(el) }
        fn value(&self, el: &El) -> Option<String> { self.bus().ok()?.value(el) }
        fn can_value(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.can_value(el)) }
        fn set_value(&self, el: &El, text: &str) -> Result<(), ErrorCode> { self.bus()?.set_value(el, text) }
        fn replace_text_quiet(&self, el: &El, start: usize, len: Option<usize>, text: &str) -> Result<(), ErrorCode> { self.bus()?.replace_text_quiet(el, start, len, text) }
        fn click_quiet(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.click_quiet(el) }
        fn can_invoke(&self, el: &El) -> bool { self.bus().ok().is_some_and(|b| b.can_invoke(el)) }
        fn invoke(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.invoke(el) }
        fn foreground(&self) -> Option<String> { self.bus().ok()?.foreground() }
        fn foreground_window(&self) -> Option<(String, u64)> { self.bus().ok()?.foreground_window() }
        fn set_foreground(&self, handle: u64, app: &str) -> Result<(), ErrorCode> { self.bus()?.set_foreground(handle, app) }
        fn scroll_into_view(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.scroll_into_view(el) }
        fn set_focus(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.set_focus(el) }
        fn has_focus(&self, el: &El) -> Option<bool> { self.bus().ok()?.has_focus(el) }
        fn expand(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.expand(el) }
        fn is_expanded(&self, el: &El) -> Option<bool> { self.bus().ok()?.is_expanded(el) }
        fn range(&self, el: &El) -> Option<RangeInfo> { self.bus().ok()?.range(el) }
        fn set_range(&self, el: &El, value: f64) -> Result<(), ErrorCode> { self.bus()?.set_range(el, value) }
        fn selection(&self, el: &El) -> Option<(usize, usize)> { self.bus().ok()?.selection(el) }
        fn select_text(&self, el: &El, start: usize, len: usize) -> Result<(), ErrorCode> { self.bus()?.select_text(el, start, len) }
        fn selected_text(&self, el: &El) -> Option<String> { self.bus().ok()?.selected_text(el) }
        fn focused(&self, app: &str) -> Option<El> { self.bus().ok()?.focused(app) }
        fn idle_secs(&self) -> Option<f64> { self.bus().ok()?.idle_secs() }
        fn send_keys(&self, events: &[KeyEvent]) -> Result<(), ErrorCode> { self.bus()?.send_keys(events) }
        fn activate_window(&self, el: &El) -> Result<(), ErrorCode> { self.bus()?.activate_window(el) }
        fn spawn(&self, program: &str) -> Result<u32, ErrorCode> { self.bus()?.spawn(program) }
        fn window_facts(&self, el: &El) -> Option<WindowFacts> { self.bus().ok()?.window_facts(el) }
        fn window_write(&self, el: &El, op: &deskhand_core::WindowOp) -> Result<(), ErrorCode> { self.bus()?.window_write(el, op) }
        fn unavailable_detail(&self, _app: &str) -> Option<String> { take_unavailable_detail() }
        fn empty_tree_cause(&self, app: &str) -> Option<deskhand_core::EmptyTreeCause> {
            let bus = self.bus().ok()?;
            for w in top_windows(&bus.auto, app) {
                let pid = unsafe { w.CurrentProcessId() }.unwrap_or(0);
                if pid > 0 {
                    let opened = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32) };
                    match opened {
                        Ok(h) => unsafe { let _ = CloseHandle(h); },
                        Err(_) => return Some(deskhand_core::EmptyTreeCause::OtherAccountOrIntegrity),
                    }
                }
                if let Ok(hwnd) = unsafe { w.CurrentNativeWindowHandle() } {
                    if !hwnd.is_invalid() && unsafe { IsIconic(hwnd) }.as_bool() {
                        return Some(deskhand_core::EmptyTreeCause::WindowMinimized);
                    }
                }
            }
            None
        }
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
