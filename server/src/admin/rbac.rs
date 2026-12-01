use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    SuperAdmin,
    Admin,
    Support,
    ReadOnly,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::SuperAdmin, Role::Admin, Role::Support, Role::ReadOnly];

    pub fn parse(value: &str) -> Option<Role> {
        match value {
            "super_admin" => Some(Role::SuperAdmin),
            "admin" => Some(Role::Admin),
            "support" => Some(Role::Support),
            "read_only" => Some(Role::ReadOnly),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::SuperAdmin => "super_admin",
            Role::Admin => "admin",
            Role::Support => "support",
            Role::ReadOnly => "read_only",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::SuperAdmin => "Super Administrator",
            Role::Admin => "Administrator",
            Role::Support => "Support",
            Role::ReadOnly => "Read only",
        }
    }

    pub fn allows(self, permission: Permission) -> bool {
        use Permission::*;
        match self {
            Role::SuperAdmin => true,
            Role::Admin => !matches!(permission, ManageAdmins | ManageSettings),
            Role::Support => matches!(
                permission,
                ViewDashboard
                    | ViewUsers
                    | ManageUsers
                    | ResetUsage
                    | ViewBilling
                    | ViewAi
                    | ViewSecurity
                    | ViewSystem
            ),
            Role::ReadOnly => matches!(
                permission,
                ViewDashboard | ViewUsers | ViewBilling | ViewAi | ViewSystem
            ),
        }
    }

    pub fn permissions(self) -> Vec<Permission> {
        Permission::ALL
            .into_iter()
            .filter(|permission| self.allows(*permission))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    ViewDashboard,
    ViewUsers,
    ManageUsers,
    ResetUsage,
    DeleteUsers,
    ViewBilling,
    ManageSubscriptions,
    IssueRefunds,
    ManagePlans,
    ViewAi,
    ManageModels,
    ViewSecurity,
    ManageDevices,
    ViewAudit,
    ViewSystem,
    ManageAdmins,
    ManageSettings,
}

impl Permission {
    pub const ALL: [Permission; 17] = [
        Permission::ViewDashboard,
        Permission::ViewUsers,
        Permission::ManageUsers,
        Permission::ResetUsage,
        Permission::DeleteUsers,
        Permission::ViewBilling,
        Permission::ManageSubscriptions,
        Permission::IssueRefunds,
        Permission::ManagePlans,
        Permission::ViewAi,
        Permission::ManageModels,
        Permission::ViewSecurity,
        Permission::ManageDevices,
        Permission::ViewAudit,
        Permission::ViewSystem,
        Permission::ManageAdmins,
        Permission::ManageSettings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Permission::ViewDashboard => "View dashboard",
            Permission::ViewUsers => "View users",
            Permission::ManageUsers => "Suspend users and end sessions",
            Permission::ResetUsage => "Reset usage limits",
            Permission::DeleteUsers => "Delete user accounts",
            Permission::ViewBilling => "View billing",
            Permission::ManageSubscriptions => "Grant, change and cancel plans",
            Permission::IssueRefunds => "Issue refunds",
            Permission::ManagePlans => "Edit plans and pricing",
            Permission::ViewAi => "View AI analytics",
            Permission::ManageModels => "Configure models",
            Permission::ViewSecurity => "View security logs and IP addresses",
            Permission::ManageDevices => "Block devices",
            Permission::ViewAudit => "View audit log",
            Permission::ViewSystem => "View system health",
            Permission::ManageAdmins => "Manage administrators",
            Permission::ManageSettings => "Change platform settings",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_round_trip() {
        for role in Role::ALL {
            assert_eq!(Role::parse(role.as_str()), Some(role));
        }
        assert_eq!(Role::parse("owner"), None);
    }

    #[test]
    fn only_super_admins_manage_admins_and_settings() {
        for role in Role::ALL {
            assert_eq!(
                role.allows(Permission::ManageAdmins),
                role == Role::SuperAdmin
            );
            assert_eq!(
                role.allows(Permission::ManageSettings),
                role == Role::SuperAdmin
            );
        }
    }

    #[test]
    fn read_only_cannot_change_anything() {
        let mutating = [
            Permission::ManageUsers,
            Permission::ResetUsage,
            Permission::DeleteUsers,
            Permission::ManageSubscriptions,
            Permission::IssueRefunds,
            Permission::ManagePlans,
            Permission::ManageModels,
            Permission::ManageDevices,
            Permission::ManageAdmins,
            Permission::ManageSettings,
        ];
        for permission in mutating {
            assert!(!Role::ReadOnly.allows(permission), "{permission:?}");
        }
        assert!(!Role::ReadOnly.allows(Permission::ViewSecurity));
        assert!(!Role::ReadOnly.allows(Permission::ViewAudit));
    }

    #[test]
    fn support_cannot_touch_money() {
        assert!(!Role::Support.allows(Permission::IssueRefunds));
        assert!(!Role::Support.allows(Permission::ManageSubscriptions));
        assert!(!Role::Support.allows(Permission::ManagePlans));
        assert!(!Role::Support.allows(Permission::DeleteUsers));
        assert!(Role::Support.allows(Permission::ManageUsers));
    }

    #[test]
    fn permission_list_is_complete() {
        assert_eq!(Role::SuperAdmin.permissions().len(), Permission::ALL.len());
    }
}
