use serde::{Deserialize, Serialize};

/// The two global roles of an application account. A project role is a separate
/// `app_role`; conflating the two would turn a project grant into company-wide access.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum AppRole {
    Admin,
    Operator,
}

impl AppRole {
    pub const ALL: [Self; 2] = [Self::Admin, Self::Operator];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "Admin",
            Self::Operator => "Operator",
        }
    }
}

impl std::str::FromStr for AppRole {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim() {
            "Admin" => Ok(Self::Admin),
            "Operator" => Ok(Self::Operator),
            _ => Err("Global role must be Admin or Operator.".into()),
        }
    }
}

impl std::fmt::Display for AppRole {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An active Admin may become Operator or inactive only while another active Admin
/// remains. Changes to an Operator or an already inactive account cannot remove the
/// last administrator.
pub fn can_weaken(
    current_role: AppRole,
    current_is_active: bool,
    next_role: AppRole,
    next_is_active: bool,
    active_admin_count: u32,
) -> bool {
    current_role != AppRole::Admin
        || !current_is_active
        || (next_role == AppRole::Admin && next_is_active)
        || active_admin_count > 1
}

/// A signed-in account may not strip its own ability to sign in. The last-admin
/// guard covers the COMPANY, this covers the caller: without it an Admin who is
/// the only remaining active Admin could still demote themselves and leave the
/// tenant with no administrator able to reverse the change.
pub fn can_weaken_self(
    caller_id: i64,
    target_id: i64,
    next_is_admin: bool,
    next_is_active: bool,
) -> bool {
    caller_id != target_id || (next_is_admin && next_is_active)
}

/// Port of WMS.Domain.Security.PasswordRules.Validate. .NET counts UTF-16
/// code units and has NO upper bound; an arbitrary 256-char cap here would
/// refuse a password the panel accepts.
pub fn validate_password(password: &str) -> Result<(), String> {
    if password.is_empty() {
        return Err("Enter a password.".into());
    }
    if password.encode_utf16().count() < 8 {
        return Err("Use at least 8 characters.".into());
    }
    Ok(())
}

/// A display name to a stable ASCII key: Vietnamese diacritics fold to their base
/// letter, so "Kỹ thuật" becomes "ky-thuat". The caller adds a suffix when the key
/// is already taken.
pub fn role_slug(name: &str) -> String {
    let folded: String = name
        .trim()
        .chars()
        .map(|character| {
            if character.is_ascii() {
                character.to_ascii_lowercase()
            } else {
                match character {
                    'á' | 'à' | 'ả' | 'ã' | 'ạ' | 'ă' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' | 'â' | 'ấ'
                    | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' => 'a',
                    'đ' => 'd',
                    'ê' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => 'e',
                    'ó' | 'ò' | 'ỏ' | 'õ' | 'ọ' | 'ô' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ'
                    | 'ờ' | 'ở' | 'ỡ' | 'ợ' => 'o',
                    'ú' | 'ù' | 'ủ' | 'ũ' | 'ụ' | 'ư' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => {
                        'u'
                    }
                    'Đ' => 'd',
                    'ý' | 'ỳ' | 'ỷ' | 'ỹ' | 'ỵ' => 'y',
                    _ => character,
                }
            }
        })
        .collect();
    let mut slug = String::with_capacity(folded.len());
    let mut separator = false;
    for character in folded.chars() {
        if character.is_ascii_alphanumeric() {
            if separator && !slug.is_empty() && !slug.ends_with('-') {
                slug.push('-');
            }
            slug.push(character);
            separator = false;
        } else if matches!(character, ' ' | '-' | '_' | '.') {
            separator = true;
        }
    }
    if slug.is_empty() {
        "vai-tro".into()
    } else {
        slug
    }
}

#[test]
fn self_weakening_is_refused_even_with_another_admin() {
    // The rule only knows ids and the NEXT state; another admin makes no
    // difference to whether the caller may strip their own access.
    assert!(!can_weaken_self(7, 7, false, true));
    assert!(!can_weaken_self(7, 7, true, false));
    assert!(can_weaken_self(7, 7, true, true));
    assert!(can_weaken_self(7, 8, false, true));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_active_admin_cannot_be_demoted_or_disabled() {
        assert!(!can_weaken(
            AppRole::Admin,
            true,
            AppRole::Operator,
            true,
            1
        ));
        assert!(!can_weaken(AppRole::Admin, true, AppRole::Admin, false, 1));
        assert!(can_weaken(AppRole::Admin, true, AppRole::Operator, true, 2));
    }

    #[test]
    fn an_inactive_admin_or_operator_does_not_trip_the_guard() {
        assert!(can_weaken(
            AppRole::Admin,
            false,
            AppRole::Operator,
            true,
            1
        ));
        assert!(can_weaken(
            AppRole::Operator,
            true,
            AppRole::Operator,
            false,
            1
        ));
    }

    #[test]
    fn passwords_keep_the_existing_policy() {
        assert!(validate_password("Matkhau1@").is_ok());
        assert!(validate_password("short").is_err());
        assert!(validate_password(&"p".repeat(257)).is_ok());
        assert!(validate_password("").is_err());
    }

    #[test]
    fn vietnamese_role_names_fold_to_ascii_keys() {
        assert_eq!(role_slug("  Kỹ thuật -- NĐE  "), "ky-thuat-nde");
        assert_eq!(role_slug("Thợ hàn"), "tho-han");
        assert_eq!(role_slug("***"), "vai-tro");
    }
}
