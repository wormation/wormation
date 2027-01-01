use std::str::FromStr;

use super::Scope;

/// Tenant roles ordered by their authority over team settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Viewer,
    Operator,
    Editor,
    Admin,
    Owner,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Editor => "editor",
            Self::Admin => "admin",
            Self::Owner => "owner",
        }
    }

    pub fn allows(self, scope: Scope) -> bool {
        let minimum = match scope {
            Scope::FlowsRead | Scope::TablesRead | Scope::DashboardsRead | Scope::KvRead => {
                Self::Viewer
            }
            Scope::RunsRead | Scope::RunsExecute => Self::Operator,
            Scope::FlowsWrite
            | Scope::CredentialsRead
            | Scope::TablesWrite
            | Scope::KvWrite
            | Scope::EnvironmentVariablesWrite
            | Scope::DashboardsWrite => Self::Editor,
            Scope::Admin | Scope::FlowsPurge | Scope::TablesManage => Self::Admin,
        };
        self >= minimum
    }
}

impl FromStr for Role {
    type Err = &'static str;

    fn from_str(role: &str) -> Result<Self, Self::Err> {
        match role {
            "viewer" => Ok(Self::Viewer),
            "operator" => Ok(Self::Operator),
            "editor" => Ok(Self::Editor),
            "admin" => Ok(Self::Admin),
            "owner" => Ok(Self::Owner),
            _ => Err("unknown tenant role"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_permission_matrix() {
        for (role, expected) in [
            (
                Role::Viewer,
                vec![
                    Scope::FlowsRead,
                    Scope::TablesRead,
                    Scope::DashboardsRead,
                    Scope::KvRead,
                ],
            ),
            (
                Role::Operator,
                vec![
                    Scope::FlowsRead,
                    Scope::RunsRead,
                    Scope::RunsExecute,
                    Scope::TablesRead,
                    Scope::DashboardsRead,
                    Scope::KvRead,
                ],
            ),
            (
                Role::Editor,
                vec![
                    Scope::FlowsRead,
                    Scope::FlowsWrite,
                    Scope::RunsRead,
                    Scope::RunsExecute,
                    Scope::CredentialsRead,
                    Scope::TablesRead,
                    Scope::TablesWrite,
                    Scope::DashboardsRead,
                    Scope::DashboardsWrite,
                    Scope::KvRead,
                    Scope::KvWrite,
                    Scope::EnvironmentVariablesWrite,
                ],
            ),
            (Role::Admin, Scope::ALL.to_vec()),
            (Role::Owner, Scope::ALL.to_vec()),
        ] {
            assert_eq!(
                Scope::ALL
                    .into_iter()
                    .filter(|scope| role.allows(*scope))
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }
}
