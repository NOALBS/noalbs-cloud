use db::{
    DbPool,
    oauth::OAuthScope,
    workspaces::{MemberAccess, WorkspacePermission as Permission, WorkspaceRoleEnum},
};
use url::Url;
use uuid::Uuid;

pub(crate) fn redirect_uri(value: &str) -> Option<Url> {
    if value.len() > 500
        || value
            .bytes()
            .any(|b| b.is_ascii_control() || b == b' ' || b == b'\\')
    {
        return None;
    }
    let (scheme, rest) = value.split_once("://")?;
    let (authority, _) = authority_and_suffix(rest);
    let url = Url::parse(value).ok()?;
    if authority.is_empty() || authority.contains('@') || url.fragment().is_some() {
        return None;
    }
    match scheme {
        "https" if url.has_host() => Some(url),
        "http"
            if url.host_str().is_some_and(|host| {
                matches!(host, "127.0.0.1" | "[::1]")
                    && (authority == host
                        || authority
                            .strip_prefix(host)
                            .is_some_and(|suffix| suffix.starts_with(':')))
            }) =>
        {
            Some(url)
        }
        _ => None,
    }
}

fn authority_and_suffix(rest: &str) -> (&str, &str) {
    let index = rest.find(['/', '?']).unwrap_or(rest.len());
    rest.split_at(index)
}

fn without_port(value: &str) -> &str {
    let (_, rest) = value.split_once("://").expect("validated redirect");
    authority_and_suffix(rest).1
}

pub(super) fn registered_redirect(value: &str, registered: &[String]) -> Option<Url> {
    let url = redirect_uri(value)?;
    registered
        .iter()
        .any(|registration| {
            if registration == value {
                return true;
            }
            url.scheme() == "http"
                && redirect_uri(registration)
                    .is_some_and(|other| other.scheme() == "http" && other.host() == url.host())
                && without_port(registration) == without_port(value)
        })
        .then_some(url)
}

pub(crate) fn impersonates_noalbs(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    normalized.contains("noalbs")
}

pub(super) fn valid_challenge(challenge: &str) -> bool {
    challenge.len() == 43
        && challenge
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(super) fn pkce_challenge(verifier: &str) -> Option<String> {
    ((43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b)))
    .then(|| common::tokens::pkce_s256_challenge(verifier))
}

pub(super) fn scopes(value: &str) -> Option<Vec<OAuthScope>> {
    let mut scopes = Vec::new();
    for name in value.split(' ') {
        let scope = OAuthScope::parse(name)?;
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    Some(scopes)
}

fn allows(member: &MemberAccess) -> bool {
    (member.allowed || member.organization_allowed) && !admins_only_blocked(member)
}

fn admins_only_blocked(member: &MemberAccess) -> bool {
    member.apps_admins_only
        && !member.organization_allowed
        && member.member_role == Some(WorkspaceRoleEnum::Operator)
}

pub(super) struct GrantAccess {
    /// Scopes the member can use right now.
    pub(super) scopes: Vec<OAuthScope>,
    /// Scopes the member's role allows, even while staff suspend the workspace.
    pub(super) role_scopes: Vec<OAuthScope>,
    pub(super) admins_only_blocked: bool,
}

pub(super) async fn grant_access(
    db: &DbPool,
    workspace: Uuid,
    user: Uuid,
) -> Result<GrantAccess, db::Error> {
    use db::workspaces::member_access;
    let (account, view, control, manage) = tokio::try_join!(
        member_access(db, workspace, user, Permission::ACCOUNT_VIEW),
        member_access(db, workspace, user, Permission::SWITCHER_VIEW),
        member_access(db, workspace, user, Permission::SWITCHER_CONTROL),
        member_access(db, workspace, user, Permission::SWITCHER_MANAGE),
    )?;

    let role_allows = |scope: &OAuthScope| match scope {
        OAuthScope::WorkspaceRead => allows(&account),
        OAuthScope::SwitchersRead => allows(&view),
        OAuthScope::SwitchersControl | OAuthScope::StreamInfoWrite | OAuthScope::DevicesControl => {
            allows(&control)
        }
        // secrets_allowed() excludes support; these are direct or org permissions only.
        OAuthScope::SwitchersManage | OAuthScope::SecretsRead => allows(&manage),
    };
    let role_scopes: Vec<_> = OAuthScope::ALL
        .iter()
        .copied()
        .filter(role_allows)
        .collect();
    let scopes = role_scopes
        .iter()
        .copied()
        .filter(|scope| match scope {
            OAuthScope::SwitchersControl
            | OAuthScope::StreamInfoWrite
            | OAuthScope::DevicesControl => control.suspended_reason.is_none(),
            OAuthScope::SwitchersManage | OAuthScope::SecretsRead => {
                manage.suspended_reason.is_none()
            }
            OAuthScope::WorkspaceRead | OAuthScope::SwitchersRead => true,
        })
        .collect();
    Ok(GrantAccess {
        scopes,
        role_scopes,
        admins_only_blocked: admins_only_blocked(&account),
    })
}
