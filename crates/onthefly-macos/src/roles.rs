//! Pure mapping from accessibility roles to the normalised roles in
//! `onthefly_types::UiElement`.

/// Normalised role for an `AXRole` / `AXSubrole` pair, or `None` for
/// containers and anything else we only walk through.
pub fn normalise_role(role: &str, subrole: &str) -> Option<&'static str> {
    // Subroles that override the role.
    match subrole {
        "AXSecureTextField" => return Some("securetextfield"),
        "AXTabButton" => return Some("tab"),
        "AXSwitch" | "AXToggle" => return Some("checkbox"),
        "AXSearchField" => return Some("textfield"),
        _ => {}
    }
    Some(match role {
        // Never trust a subrole alone for something this sensitive.
        "AXSecureTextField" => "securetextfield",
        "AXButton" | "AXMenuButton" | "AXDisclosureTriangle" => "button",
        "AXLink" => "link",
        "AXTextField" | "AXTextArea" | "AXSearchField" | "AXDateField" | "AXTimeField" => "textfield",
        "AXCheckBox" => "checkbox",
        "AXRadioButton" => "radio",
        "AXMenuItem" => "menuitem",
        "AXMenuBarItem" => "menubaritem",
        "AXMenu" => "menu",
        "AXDockItem" => "dockitem",
        "AXSheet" | "AXPopover" | "AXDrawer" => "window",
        "AXTab" => "tab",
        "AXComboBox" | "AXPopUpButton" => "combobox",
        "AXSlider" => "slider",
        "AXStaticText" | "AXHeading" => "text",
        "AXImage" => "image",
        "AXIncrementor" | "AXColorWell" | "AXLevelIndicator" => "other",
        _ => return None,
    })
}

/// Surfaces that are listed as an element and also walked into.
pub fn is_surface(kind: &str) -> bool {
    matches!(kind, "menu" | "window")
}

/// Menu items and menu-bar items are walked into only while their submenu is
/// open (the item is selected); a closed submenu's items are not on screen.
pub fn opens_submenu(kind: &str) -> bool {
    matches!(kind, "menuitem" | "menubaritem")
}

/// Roles where the accessibility "press" action is the same thing as a plain
/// left click, so ghost-pointer mode may use it instead of the mouse.
pub fn press_equals_click(kind: &str) -> bool {
    matches!(kind, "button" | "link" | "checkbox" | "radio" | "tab" | "menuitem" | "menubaritem" | "combobox" | "dockitem")
}

/// Text and images are context, not controls: they are the first to go when
/// the element budget is exceeded, and are dropped when they have no label.
pub fn is_context_only(kind: &str) -> bool {
    matches!(kind, "text" | "image")
}

/// Roles whose value is worth reporting. Never includes `securetextfield`.
pub fn reports_value(kind: &str) -> bool {
    matches!(kind, "textfield" | "checkbox" | "radio" | "slider" | "combobox" | "other")
}

/// Keep the first `max` elements, sacrificing context-only ones (from the
/// end) before any real control.
pub fn trim_to_budget<T>(items: &mut Vec<T>, max: usize, kind_of: impl Fn(&T) -> &str) {
    let mut excess = items.len().saturating_sub(max);
    if excess == 0 {
        return;
    }
    let mut i = items.len();
    while excess > 0 && i > 0 {
        i -= 1;
        if is_context_only(kind_of(&items[i])) {
            items.remove(i);
            excess -= 1;
        }
    }
    items.truncate(max);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_roles() {
        assert_eq!(normalise_role("AXButton", ""), Some("button"));
        assert_eq!(normalise_role("AXLink", ""), Some("link"));
        assert_eq!(normalise_role("AXTextArea", ""), Some("textfield"));
        assert_eq!(normalise_role("AXTextField", "AXSearchField"), Some("textfield"));
        assert_eq!(normalise_role("AXCheckBox", ""), Some("checkbox"));
        assert_eq!(normalise_role("AXCheckBox", "AXSwitch"), Some("checkbox"));
        assert_eq!(normalise_role("AXRadioButton", ""), Some("radio"));
        assert_eq!(normalise_role("AXRadioButton", "AXTabButton"), Some("tab"));
        assert_eq!(normalise_role("AXMenuItem", ""), Some("menuitem"));
        assert_eq!(normalise_role("AXMenuBarItem", ""), Some("menubaritem"));
        assert_eq!(normalise_role("AXMenu", ""), Some("menu"));
        assert_eq!(normalise_role("AXDockItem", ""), Some("dockitem"));
        assert_eq!(normalise_role("AXSheet", ""), Some("window"));
        assert_eq!(normalise_role("AXPopUpButton", ""), Some("combobox"));
        assert_eq!(normalise_role("AXSlider", ""), Some("slider"));
        assert_eq!(normalise_role("AXStaticText", ""), Some("text"));
        assert_eq!(normalise_role("AXImage", ""), Some("image"));
        assert_eq!(normalise_role("AXIncrementor", ""), Some("other"));
    }

    #[test]
    fn containers_are_not_elements() {
        for role in ["AXGroup", "AXWindow", "AXScrollArea", "AXScrollBar", "AXToolbar", "AXRow", "AXWebArea", ""] {
            assert_eq!(normalise_role(role, ""), None, "{role}");
        }
    }

    #[test]
    fn secure_fields_are_always_flagged() {
        assert_eq!(normalise_role("AXTextField", "AXSecureTextField"), Some("securetextfield"));
        assert_eq!(normalise_role("AXSecureTextField", ""), Some("securetextfield"));
        assert!(!reports_value("securetextfield"));
        assert!(reports_value("textfield"));
    }

    #[test]
    fn role_classes() {
        assert!(is_surface("menu") && is_surface("window") && !is_surface("button"));
        assert!(opens_submenu("menuitem") && opens_submenu("menubaritem") && !opens_submenu("menu"));
        for kind in ["button", "link", "checkbox", "menuitem", "dockitem"] {
            assert!(press_equals_click(kind), "{kind}");
        }
        // A click in these does more than "press" (caret, focus, drag).
        for kind in ["textfield", "securetextfield", "slider", "text", "image", "menu", "window", "other"] {
            assert!(!press_equals_click(kind), "{kind}");
        }
    }

    #[test]
    fn trimming_drops_context_first() {
        let mut v = vec!["button", "text", "link", "image", "text", "textfield"];
        trim_to_budget(&mut v, 4, |k| k);
        assert_eq!(v, vec!["button", "text", "link", "textfield"]);
        let mut v = vec!["button", "link", "textfield", "checkbox"];
        trim_to_budget(&mut v, 2, |k| k);
        assert_eq!(v, vec!["button", "link"]);
        let mut v = vec!["button"];
        trim_to_budget(&mut v, 5, |k| k);
        assert_eq!(v, vec!["button"]);
    }
}
