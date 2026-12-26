//! UI Automation: screen readers and test tools see the same nodes the keyboard moves between.

#![allow(non_upper_case_globals)] // Constants of Windows in patterns.

use minimalad_renderer::Rect;
use windows::Win32::Foundation::{E_FAIL, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_I4};
use windows::Win32::UI::Accessibility::*;
use windows::core::{BOOL, BSTR, IUnknown, Interface, PCWSTR, Result};

use crate::ui::{Event, Id, Node, Role};
use crate::window::{Host, HostRef};

/// The window itself.
struct Root(HostRef);

pub(crate) fn root(host: HostRef) -> IRawElementProviderSimple {
    Root(host).into()
}

/// One node of the last frame.
struct Element {
    host: HostRef,
    id: Id,
}

windows::core::implement_decl! {
    impl Root as Root_Impl: [IRawElementProviderSimple, IRawElementProviderFragment, IRawElementProviderFragmentRoot]
}

windows::core::implement_decl! {
    impl Element as Element_Impl: [
        IRawElementProviderSimple, IRawElementProviderFragment, IInvokeProvider, IToggleProvider, IValueProvider,
        ISelectionItemProvider
    ]
}

/// Tells the caller "nothing there": a null pointer with success.
fn nothing<T>() -> Result<T> {
    Err(windows::core::Error::empty())
}

fn gone() -> windows::core::Error {
    windows::core::HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32).into()
}

fn element(host: HostRef, id: Id) -> IRawElementProviderFragment {
    Element { host, id }.into()
}

/// Raised after the focus moved, only while somebody listens.
pub(crate) fn focus_changed(host: HostRef, id: Id) {
    // SAFETY: plain calls; the provider is kept alive by the callee as long as it needs it.
    unsafe {
        if UiaClientsAreListening().as_bool()
            && let Ok(provider) = element(host, id).cast::<IRawElementProviderSimple>()
        {
            let _ = UiaRaiseAutomationEvent(&provider, UIA_AutomationFocusChangedEventId);
        }
    }
}

fn screen_rect(host: &Host, area: Rect) -> UiaRect {
    let mut origin = POINT::default();
    // SAFETY: `origin` is a valid in and out pointer.
    let _ = unsafe { ClientToScreen(host.hwnd(), &mut origin) };
    let scale = f64::from(host.scale());
    UiaRect {
        left: f64::from(origin.x) + f64::from(area.x) * scale,
        top: f64::from(origin.y) + f64::from(area.y) * scale,
        width: f64::from(area.w) * scale,
        height: f64::from(area.h) * scale,
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }
    fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        nothing()
    }
    fn GetPropertyValue(&self, _property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        // The window supplies its name and type.
        Ok(VARIANT::default())
    }
    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        let host = self.0.upgrade().ok_or_else(gone)?;
        // SAFETY: the window exists as long as its host.
        unsafe { UiaHostProviderFromHwnd(host.hwnd()) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let host = self.0.upgrade().ok_or_else(gone)?;
        let nodes = host.nodes();
        let node = match direction {
            NavigateDirection_FirstChild => nodes.first(),
            NavigateDirection_LastChild => nodes.last(),
            _ => None,
        };
        node.map_or_else(nothing, |n| Ok(element(self.0, n.id)))
    }
    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let host = self.0.upgrade().ok_or_else(gone)?;
        Ok(screen_rect(&host, host.client_area()))
    }
    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }
    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }
    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root(self.0).into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let host = self.0.upgrade().ok_or_else(gone)?;
        let nodes = host.nodes();
        let hit = nodes.iter().rev().find(|n| {
            let r = screen_rect(&host, n.rect);
            x >= r.left && y >= r.top && x < r.left + r.width && y < r.top + r.height
        });
        hit.map_or_else(nothing, |n| Ok(element(self.0, n.id)))
    }
    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let host = self.0.upgrade().ok_or_else(gone)?;
        host.focus().map_or_else(nothing, |id| Ok(element(self.0, id)))
    }
}

impl Element {
    fn node(&self) -> Result<(std::rc::Rc<Host>, Node)> {
        let host = self.host.upgrade().ok_or_else(gone)?;
        let node = host.nodes().iter().find(|n| n.id == self.id).cloned().ok_or_else(gone)?;
        Ok((host, node))
    }

    fn act(&self) -> Result<()> {
        let (host, node) = self.node()?;
        if !node.enabled {
            return Err(windows::core::HRESULT(UIA_E_ELEMENTNOTENABLED as i32).into());
        }
        host.post(Event::Invoke(self.id));
        Ok(())
    }
}

fn control_type(role: Role) -> UIA_CONTROLTYPE_ID {
    match role {
        Role::Text => UIA_TextControlTypeId,
        Role::Button => UIA_ButtonControlTypeId,
        Role::CheckBox => UIA_CheckBoxControlTypeId,
        Role::RadioButton => UIA_RadioButtonControlTypeId,
        Role::ComboBox => UIA_ComboBoxControlTypeId,
        Role::Edit => UIA_EditControlTypeId,
        Role::Link => UIA_HyperlinkControlTypeId,
        Role::Tab => UIA_TabItemControlTypeId,
        Role::ListItem => UIA_ListItemControlTypeId,
        Role::Row => UIA_DataItemControlTypeId,
        Role::Header => UIA_HeaderItemControlTypeId,
        Role::MenuItem => UIA_MenuItemControlTypeId,
        Role::Image => UIA_ImageControlTypeId,
        Role::Slider => UIA_SliderControlTypeId,
        Role::ProgressBar => UIA_ProgressBarControlTypeId,
        Role::Group => UIA_GroupControlTypeId,
        Role::Dialog => UIA_PaneControlTypeId,
    }
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        let (_, node) = self.node()?;
        let supported = match pattern {
            UIA_InvokePatternId => matches!(
                node.role,
                Role::Button | Role::Link | Role::MenuItem | Role::Header | Role::ComboBox | Role::Row
            ),
            UIA_TogglePatternId => node.checked.is_some(),
            UIA_ValuePatternId => node.value.is_some(),
            UIA_SelectionItemPatternId => node.selected.is_some(),
            _ => false,
        };
        if supported { element(self.host, self.id).cast() } else { nothing() }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let (host, node) = self.node()?;
        Ok(match property {
            UIA_ControlTypePropertyId => VARIANT::from(control_type(node.role).0),
            UIA_NamePropertyId => VARIANT::from(BSTR::from(&*node.name)),
            UIA_HelpTextPropertyId => node.help.map_or_else(VARIANT::default, |h| VARIANT::from(BSTR::from(&*h))),
            UIA_AutomationIdPropertyId => VARIANT::from(BSTR::from(format!("{:x}", node.id.0))),
            UIA_IsEnabledPropertyId => VARIANT::from(node.enabled),
            UIA_IsKeyboardFocusablePropertyId => VARIANT::from(node.focusable),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(host.focus() == Some(node.id)),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            UIA_IsOffscreenPropertyId => VARIANT::from(node.rect.is_empty()),
            UIA_IsDialogPropertyId => VARIANT::from(node.role == Role::Dialog),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        nothing()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let host = self.host.upgrade().ok_or_else(gone)?;
        if direction == NavigateDirection_Parent {
            return Ok(Root(self.host).into());
        }
        let nodes = host.nodes();
        let at = nodes.iter().position(|n| n.id == self.id).ok_or_else(gone)?;
        let to = match direction {
            NavigateDirection_NextSibling => nodes.get(at + 1),
            NavigateDirection_PreviousSibling => at.checked_sub(1).and_then(|i| nodes.get(i)),
            _ => None,
        };
        to.map_or_else(nothing, |n| Ok(element(self.host, n.id)))
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        let id = self.id.0;
        let parts = [UiaAppendRuntimeId as i32, id as i32, (id >> 32) as i32];
        // SAFETY: a new array of three integers; ownership goes to the caller.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, parts.len() as u32);
            if array.is_null() {
                return Err(E_FAIL.into());
            }
            for (index, part) in parts.iter().enumerate() {
                SafeArrayPutElement(array, &(index as i32), (part as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let (host, node) = self.node()?;
        Ok(screen_rect(&host, node.rect))
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        let (host, node) = self.node()?;
        if node.focusable {
            host.set_focus(node.id);
        }
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root(self.host).into())
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> Result<()> {
        self.act()
    }
}

impl IToggleProvider_Impl for Element_Impl {
    fn Toggle(&self) -> Result<()> {
        self.act()
    }
    fn ToggleState(&self) -> Result<ToggleState> {
        let (_, node) = self.node()?;
        Ok(if node.checked == Some(true) { ToggleState_On } else { ToggleState_Off })
    }
}

impl IValueProvider_Impl for Element_Impl {
    fn SetValue(&self, value: &PCWSTR) -> Result<()> {
        let (host, node) = self.node()?;
        if node.role != Role::Edit || !node.enabled {
            return Err(windows::core::HRESULT(UIA_E_ELEMENTNOTENABLED as i32).into());
        }
        // SAFETY: UI Automation passes a null-terminated string that lives during the call.
        let text = unsafe { value.to_string() }.unwrap_or_default();
        host.post(Event::SetValue(self.id, text));
        Ok(())
    }
    fn Value(&self) -> Result<BSTR> {
        let (_, node) = self.node()?;
        Ok(BSTR::from(node.value.as_deref().unwrap_or("")))
    }
    fn IsReadOnly(&self) -> Result<BOOL> {
        let (_, node) = self.node()?;
        Ok((node.role != Role::Edit || !node.enabled).into())
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> Result<()> {
        self.act()
    }
    fn AddToSelection(&self) -> Result<()> {
        self.act()
    }
    fn RemoveFromSelection(&self) -> Result<()> {
        Ok(())
    }
    fn IsSelected(&self) -> Result<BOOL> {
        let (_, node) = self.node()?;
        Ok((node.selected == Some(true)).into())
    }
    fn SelectionContainer(&self) -> Result<IRawElementProviderSimple> {
        nothing()
    }
}
