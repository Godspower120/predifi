#![cfg(test)]

use super::*;
use soroban_sdk::testutils::{Address as _, Events, Ledger};
use soroban_sdk::{Address, Env, Symbol, TryFromVal};

/// Returns true if an event with the given first topic was emitted in this test.
fn event_emitted(env: &Env, topic: &str) -> bool {
    let expected = Symbol::new(env, topic);
    env.events().all().iter().any(|event| {
        event
            .1
            .get(0)
            .map(|value| Symbol::try_from_val(env, &value).is_ok_and(|symbol| symbol == expected))
            .unwrap_or(false)
    })
}

#[test]
fn test_initialization() {
    let env = Env::default();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);

    assert_eq!(client.get_admin(), admin);
}

#[test]
fn test_double_initialization() {
    let env = Env::default();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);
    let result = client.try_init(&admin);
    assert!(result.is_err()); // init panics with an error code, which results in an InvokeError
}

#[test]
fn test_role_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);

    client.assign_role(&admin, &user, &Role::Operator);
    assert!(client.has_role(&user, &Role::Operator));
}

#[test]
fn test_role_revocation() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);

    client.assign_role(&admin, &user, &Role::Operator);
    assert!(client.has_role(&user, &Role::Operator));

    client.revoke_role(&admin, &user, &Role::Operator);
    assert!(!client.has_role(&user, &Role::Operator));
}

#[test]
fn test_role_transfer() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user1 = Address::generate(&env);
    let user2 = Address::generate(&env);

    client.init(&admin);

    client.assign_role(&admin, &user1, &Role::Operator);
    assert!(client.has_role(&user1, &Role::Operator));

    client.transfer_role(&admin, &user1, &user2, &Role::Operator);
    assert!(!client.has_role(&user1, &Role::Operator));
    assert!(client.has_role(&user2, &Role::Operator));
}

#[test]
fn test_admin_transfer() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin1 = Address::generate(&env);
    let admin2 = Address::generate(&env);

    client.init(&admin1);
    assert_eq!(client.get_admin(), admin1);

    // The legacy entry point now only nominates; the handoff is not complete
    // until the nominee accepts.
    client.transfer_admin(&admin1, &admin2);
    assert_eq!(client.get_admin(), admin1);
    assert_eq!(client.get_proposed_admin(), Some(admin2.clone()));
    assert!(client.has_role(&admin1, &Role::Admin));
    assert!(!client.has_role(&admin2, &Role::Admin));

    client.accept_admin_role(&admin2);
    assert_eq!(client.get_admin(), admin2);
    assert!(client.has_role(&admin2, &Role::Admin));
    assert!(!client.has_role(&admin1, &Role::Admin));
}

#[test]
fn test_propose_and_accept_admin_transfer() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin1 = Address::generate(&env);
    let admin2 = Address::generate(&env);

    client.init(&admin1);
    client.propose_new_admin(&admin1, &admin2);

    assert_eq!(client.get_admin(), admin1);
    assert_eq!(client.get_proposed_admin(), Some(admin2.clone()));

    client.accept_admin_role(&admin2);

    assert_eq!(client.get_admin(), admin2.clone());
    assert_eq!(client.get_proposed_admin(), None);
    assert!(client.has_role(&admin2, &Role::Admin));
    assert!(!client.has_role(&admin1, &Role::Admin));
}

#[test]
fn test_only_proposed_admin_can_accept_admin_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin1 = Address::generate(&env);
    let admin2 = Address::generate(&env);
    let random_user = Address::generate(&env);

    client.init(&admin1);
    client.propose_new_admin(&admin1, &admin2);

    let result = client.try_accept_admin_role(&random_user);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));

    assert_eq!(client.get_admin(), admin1);
    assert_eq!(client.get_proposed_admin(), Some(admin2));
}

#[test]
fn test_unauthorized_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let non_admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);

    // non_admin tries to assign a role
    let result = client.try_assign_role(&non_admin, &user, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
}
#[test]
fn test_is_admin() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let non_admin = Address::generate(&env);

    client.init(&admin);

    // Check that admin is recognized as admin
    assert!(client.is_admin(&admin));

    // Check that non-admin is not admin
    assert!(!client.is_admin(&non_admin));
}

#[test]
fn test_revoke_all_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);

    // Assign multiple roles to user
    client.assign_role(&admin, &user, &Role::Operator);
    client.assign_role(&admin, &user, &Role::Moderator);

    assert!(client.has_role(&user, &Role::Operator));
    assert!(client.has_role(&user, &Role::Moderator));

    // Revoke all roles at once
    client.revoke_all_roles(&admin, &user);

    // Verify all roles are removed
    assert!(!client.has_role(&user, &Role::Operator));
    assert!(!client.has_role(&user, &Role::Moderator));
    assert!(!client.has_role(&user, &Role::Admin));
}

#[test]
fn test_revoke_all_roles_unauthorized() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let non_admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);
    client.assign_role(&admin, &user, &Role::Operator);

    // Non-admin tries to revoke all roles
    let result = client.try_revoke_all_roles(&non_admin, &user);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
}

#[test]
fn test_has_any_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);

    client.init(&admin);

    // User has no roles yet
    let mut empty_roles = soroban_sdk::Vec::new(&env);
    empty_roles.push_back(Role::Operator);
    empty_roles.push_back(Role::Moderator);
    assert!(!client.has_any_role(&user, &empty_roles));

    // Assign Operator role to user
    client.assign_role(&admin, &user, &Role::Operator);

    // Now user should have any role (Operator is in the list)
    assert!(client.has_any_role(&user, &empty_roles));

    // Create a list with roles user doesn't have
    let mut other_roles = soroban_sdk::Vec::new(&env);
    other_roles.push_back(Role::Admin);
    other_roles.push_back(Role::Moderator);

    // User still has Operator (not in this list), so should return false
    assert!(!client.has_any_role(&user, &other_roles));

    // Add Admin to the list - still false because user is not admin
    let mut mixed_roles = soroban_sdk::Vec::new(&env);
    mixed_roles.push_back(Role::Operator);
    mixed_roles.push_back(Role::Admin);

    // Now should be true because user has Operator
    assert!(client.has_any_role(&user, &mixed_roles));
}

// ─── Role documentation tests ────────────────────────────────────────────────
// These tests verify that each role (Admin=0, Operator=1, Moderator=2,
// Oracle=3, User=4) can be assigned, detected, and revoked correctly, and
// that the numeric discriminants match the documented values.

/// Admin role (value 0) is automatically assigned on init and is detectable
/// via both `has_role` and `is_admin`.
#[test]
fn test_admin_role_value_and_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);

    // Admin role (0) is set automatically during init
    assert!(client.has_role(&admin, &Role::Admin));
    assert!(client.is_admin(&admin));

    // Numeric discriminant must be 0
    assert_eq!(Role::Admin as u32, 0);
}

/// Operator role (value 1) can be granted by admin and checked with has_role.
/// This role maps to resolve_pool / cancel_pool / set_stake_limits in predifi-contract.
#[test]
fn test_operator_role_value_and_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let operator = Address::generate(&env);
    client.init(&admin);

    // Numeric discriminant must be 1
    assert_eq!(Role::Operator as u32, 1);

    assert!(!client.has_role(&operator, &Role::Operator));
    client.assign_role(&admin, &operator, &Role::Operator);
    assert!(client.has_role(&operator, &Role::Operator));

    // Operator does not gain Admin privileges
    assert!(!client.has_role(&operator, &Role::Admin));
    assert!(!client.is_admin(&operator));
}

/// Moderator role (value 2) can be assigned and revoked independently.
#[test]
fn test_moderator_role_value_and_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let moderator = Address::generate(&env);
    client.init(&admin);

    // Numeric discriminant must be 2
    assert_eq!(Role::Moderator as u32, 2);

    client.assign_role(&admin, &moderator, &Role::Moderator);
    assert!(client.has_role(&moderator, &Role::Moderator));

    client.revoke_role(&admin, &moderator, &Role::Moderator);
    assert!(!client.has_role(&moderator, &Role::Moderator));
}

/// Oracle role (value 3) can be assigned and is independent of Operator.
/// This role maps to oracle_resolve (OracleCallback) in predifi-contract.
#[test]
fn test_oracle_role_value_and_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    client.init(&admin);

    // Numeric discriminant must be 3
    assert_eq!(Role::Oracle as u32, 3);

    client.assign_role(&admin, &oracle, &Role::Oracle);
    assert!(client.has_role(&oracle, &Role::Oracle));

    // Oracle does not gain Operator privileges
    assert!(!client.has_role(&oracle, &Role::Operator));
}

/// User role (value 4) can be assigned and revoked.
#[test]
fn test_user_role_value_and_assignment() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Numeric discriminant must be 4
    assert_eq!(Role::User as u32, 4);

    client.assign_role(&admin, &user, &Role::User);
    assert!(client.has_role(&user, &Role::User));

    client.revoke_role(&admin, &user, &Role::User);
    assert!(!client.has_role(&user, &Role::User));
}

/// Roles are independent: assigning one role does not grant any other role.
#[test]
fn test_roles_are_independent() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &user, &Role::Operator);

    // Only Operator is set; all other roles must be absent
    assert!(client.has_role(&user, &Role::Operator));
    assert!(!client.has_role(&user, &Role::Admin));
    assert!(!client.has_role(&user, &Role::Moderator));
    assert!(!client.has_role(&user, &Role::Oracle));
    assert!(!client.has_role(&user, &Role::User));
}

/// A single address can hold multiple roles simultaneously.
#[test]
fn test_multiple_roles_on_same_address() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let multi = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &multi, &Role::Operator);
    client.assign_role(&admin, &multi, &Role::Oracle);
    client.assign_role(&admin, &multi, &Role::Moderator);

    assert!(client.has_role(&multi, &Role::Operator));
    assert!(client.has_role(&multi, &Role::Oracle));
    assert!(client.has_role(&multi, &Role::Moderator));
    assert!(!client.has_role(&multi, &Role::Admin));
}

/// `has_any_role` returns true when the user holds at least one of the queried roles.
/// Covers the Operator+Oracle combination used by predifi-contract resolution checks.
#[test]
fn test_has_any_role_operator_oracle() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &oracle, &Role::Oracle);

    let mut roles = soroban_sdk::Vec::new(&env);
    roles.push_back(Role::Operator);
    roles.push_back(Role::Oracle);

    // Oracle role satisfies the check even though Operator is absent
    assert!(client.has_any_role(&oracle, &roles));
}

/// After the legacy `transfer_admin` nomination is accepted, the new admin
/// holds Admin role (0) and the old admin loses it.
#[test]
fn test_admin_transfer_updates_role_storage() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin1 = Address::generate(&env);
    let admin2 = Address::generate(&env);
    client.init(&admin1);

    client.transfer_admin(&admin1, &admin2);
    assert!(client.has_role(&admin1, &Role::Admin));
    assert!(!client.has_role(&admin2, &Role::Admin));

    client.accept_admin_role(&admin2);

    assert!(client.has_role(&admin2, &Role::Admin));
    assert!(client.is_admin(&admin2));
    assert!(!client.has_role(&admin1, &Role::Admin));
    assert!(!client.is_admin(&admin1));
}

/// `revoke_all_roles` removes every role (0-4) from the target address.
#[test]
fn test_revoke_all_roles_clears_all_five_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    for role in [Role::Operator, Role::Moderator, Role::Oracle, Role::User] {
        client.assign_role(&admin, &user, &role);
    }

    client.revoke_all_roles(&admin, &user);

    assert!(!client.has_role(&user, &Role::Admin));
    assert!(!client.has_role(&user, &Role::Operator));
    assert!(!client.has_role(&user, &Role::Moderator));
    assert!(!client.has_role(&user, &Role::Oracle));
    assert!(!client.has_role(&user, &Role::User));
}

/// Revoking a role that was never assigned returns `InsufficientPermissions`.
#[test]
fn test_revoke_unassigned_role_returns_error() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    let result = client.try_revoke_role(&admin, &user, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::InsufficientPermissions)));
}

/// Transferring a role that the `from` address does not hold returns
/// `InsufficientPermissions`.
#[test]
fn test_transfer_role_from_address_without_role_returns_error() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    client.init(&admin);

    let result = client.try_transfer_role(&admin, &from, &to, &Role::Oracle);
    assert_eq!(result, Err(Ok(PrediFiError::InsufficientPermissions)));
}

// ─── get_operator_count tests ─────────────────────────────────────────────────

/// get_operator_count returns 0 when no operators have been assigned.
#[test]
fn test_get_operator_count_initially_zero() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);

    assert_eq!(client.get_operator_count(), 0);
}

/// Assigning the Operator role increments the count.
#[test]
fn test_get_operator_count_increments_on_assign() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op1 = Address::generate(&env);
    let op2 = Address::generate(&env);
    let op3 = Address::generate(&env);
    client.init(&admin);

    assert_eq!(client.get_operator_count(), 0);

    client.assign_role(&admin, &op1, &Role::Operator);
    assert_eq!(client.get_operator_count(), 1);

    client.assign_role(&admin, &op2, &Role::Operator);
    assert_eq!(client.get_operator_count(), 2);

    client.assign_role(&admin, &op3, &Role::Operator);
    assert_eq!(client.get_operator_count(), 3);
}

/// Assigning a non-Operator role does not affect the operator count.
#[test]
fn test_get_operator_count_unaffected_by_other_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &user, &Role::Oracle);
    client.assign_role(&admin, &user, &Role::Moderator);
    client.assign_role(&admin, &user, &Role::User);

    assert_eq!(client.get_operator_count(), 0);
}

/// Revoking the Operator role decrements the count.
#[test]
fn test_get_operator_count_decrements_on_revoke() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op1 = Address::generate(&env);
    let op2 = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op1, &Role::Operator);
    client.assign_role(&admin, &op2, &Role::Operator);
    assert_eq!(client.get_operator_count(), 2);

    client.revoke_role(&admin, &op1, &Role::Operator);
    assert_eq!(client.get_operator_count(), 1);

    client.revoke_role(&admin, &op2, &Role::Operator);
    assert_eq!(client.get_operator_count(), 0);
}

/// revoke_all_roles decrements operator count when the user held the Operator role.
#[test]
fn test_get_operator_count_decrements_on_revoke_all() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op, &Role::Operator);
    client.assign_role(&admin, &op, &Role::Oracle);
    assert_eq!(client.get_operator_count(), 1);

    client.revoke_all_roles(&admin, &op);
    assert_eq!(client.get_operator_count(), 0);
}

/// Simulate an out-of-sync operator counter (e.g. roles granted before the
/// counter existed): the Operator role is stored but `OperatorCount` is 0.
fn desync_operator_count(env: &Env, contract_id: &Address) {
    env.as_contract(contract_id, || {
        env.storage().instance().set(&DataKey::OperatorCount, &0u32);
    });
}

/// revoke_role must saturate at 0 rather than underflow when the counter is
/// already 0 (kills the `count > 0` → `count >= 0` mutant, issue #128).
#[test]
fn test_revoke_role_operator_count_saturates_at_zero() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op, &Role::Operator);
    desync_operator_count(&env, &contract_id);

    client.revoke_role(&admin, &op, &Role::Operator);
    assert!(!client.has_role(&op, &Role::Operator));
    assert_eq!(client.get_operator_count(), 0);
}

/// revoke_all_roles must saturate at 0 rather than underflow when the counter
/// is already 0 (kills the `count > 0` → `count >= 0` mutant, issue #128).
#[test]
fn test_revoke_all_roles_operator_count_saturates_at_zero() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op, &Role::Operator);
    desync_operator_count(&env, &contract_id);

    client.revoke_all_roles(&admin, &op);
    assert!(!client.has_role(&op, &Role::Operator));
    assert_eq!(client.get_operator_count(), 0);
}

/// Assigning the Operator role to the same address twice does not double-count.
#[test]
fn test_get_operator_count_no_double_count_on_reassign() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op, &Role::Operator);
    assert_eq!(client.get_operator_count(), 1);

    // Assigning again to the same address should not increment
    client.assign_role(&admin, &op, &Role::Operator);
    assert_eq!(client.get_operator_count(), 1);
}

/// transfer_role moves the Operator role without changing the count.
#[test]
fn test_get_operator_count_stable_on_transfer_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let op_from = Address::generate(&env);
    let op_to = Address::generate(&env);
    client.init(&admin);

    client.assign_role(&admin, &op_from, &Role::Operator);
    assert_eq!(client.get_operator_count(), 1);

    client.transfer_role(&admin, &op_from, &op_to, &Role::Operator);
    // Count should remain 1: one operator removed, one added
    assert_eq!(client.get_operator_count(), 1);
    assert!(!client.has_role(&op_from, &Role::Operator));
    assert!(client.has_role(&op_to, &Role::Operator));
}

// ─── Admin removal tests ──────────────────────────────────────────────────────
//
// These tests verify that an admin can be successfully removed from the
// Admin role through the various available mechanisms, and that the
// removal is correctly reflected in both `has_role` and `is_admin`.

/// The admin can revoke the Admin role from a secondary address that was
/// explicitly granted Admin via `assign_role`.
///
/// Flow: init → assign Admin to user → revoke Admin from user
/// Expected: user loses Admin role; original admin is unaffected.
#[test]
fn test_admin_can_revoke_admin_role_from_another_address() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let second_admin = Address::generate(&env);
    client.init(&admin);

    // Grant Admin role to a second address.
    client.assign_role(&admin, &second_admin, &Role::Admin);
    assert!(client.has_role(&second_admin, &Role::Admin));
    assert!(client.is_admin(&second_admin) || client.has_role(&second_admin, &Role::Admin));

    // Remove the Admin role from the second address.
    client.revoke_role(&admin, &second_admin, &Role::Admin);

    // The second address must no longer hold the Admin role.
    assert!(
        !client.has_role(&second_admin, &Role::Admin),
        "Admin role should be removed from second_admin after revoke_role"
    );

    // The original admin must be unaffected.
    assert!(
        client.has_role(&admin, &Role::Admin),
        "Original admin should still hold the Admin role"
    );
    assert!(
        client.is_admin(&admin),
        "Original admin should still be the contract admin"
    );
}

/// `revoke_all_roles` removes the Admin role from a target address that
/// holds it, along with any other roles that address may have.
///
/// Flow: init → assign Admin + Operator to user → revoke_all_roles
/// Expected: user loses both roles; original admin is unaffected.
#[test]
fn test_revoke_all_roles_removes_admin_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let target = Address::generate(&env);
    client.init(&admin);

    // Give the target both Admin and Operator roles.
    client.assign_role(&admin, &target, &Role::Admin);
    client.assign_role(&admin, &target, &Role::Operator);
    assert!(client.has_role(&target, &Role::Admin));
    assert!(client.has_role(&target, &Role::Operator));

    // Strip all roles from the target.
    client.revoke_all_roles(&admin, &target);

    assert!(
        !client.has_role(&target, &Role::Admin),
        "Admin role should be removed by revoke_all_roles"
    );
    assert!(
        !client.has_role(&target, &Role::Operator),
        "Operator role should also be removed by revoke_all_roles"
    );

    // The original admin must be unaffected.
    assert!(
        client.has_role(&admin, &Role::Admin),
        "Original admin should still hold the Admin role"
    );
}

/// After the legacy `transfer_admin` nomination is accepted, the old admin's
/// Admin role is removed and `is_admin` returns false for them.
#[test]
fn test_transfer_admin_removes_admin_role_from_old_admin() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let old_admin = Address::generate(&env);
    let new_admin = Address::generate(&env);
    client.init(&old_admin);

    // Confirm initial state.
    assert!(client.has_role(&old_admin, &Role::Admin));
    assert!(client.is_admin(&old_admin));
    assert!(!client.has_role(&new_admin, &Role::Admin));

    client.transfer_admin(&old_admin, &new_admin);
    // Nomination alone must not move the role.
    assert!(client.is_admin(&old_admin));
    assert!(!client.is_admin(&new_admin));
    client.accept_admin_role(&new_admin);

    // Old admin must have lost the Admin role entirely.
    assert!(
        !client.has_role(&old_admin, &Role::Admin),
        "Old admin should no longer hold the Admin role after transfer_admin"
    );
    assert!(
        !client.is_admin(&old_admin),
        "is_admin should return false for the old admin after transfer_admin"
    );

    // New admin must hold the Admin role.
    assert!(
        client.has_role(&new_admin, &Role::Admin),
        "New admin should hold the Admin role after transfer_admin"
    );
    assert!(
        client.is_admin(&new_admin),
        "is_admin should return true for the new admin after transfer_admin"
    );
}

/// After the two-step propose/accept flow, the proposing admin's Admin role
/// is removed and the accepting address becomes the sole admin.
#[test]
fn test_accept_admin_role_removes_admin_role_from_proposer() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let old_admin = Address::generate(&env);
    let new_admin = Address::generate(&env);
    client.init(&old_admin);

    client.propose_new_admin(&old_admin, &new_admin);
    client.accept_admin_role(&new_admin);

    // Old admin must have lost the Admin role.
    assert!(
        !client.has_role(&old_admin, &Role::Admin),
        "Old admin should no longer hold the Admin role after accept_admin_role"
    );
    assert!(
        !client.is_admin(&old_admin),
        "is_admin should return false for the old admin after accept_admin_role"
    );

    // New admin must hold the Admin role.
    assert!(
        client.has_role(&new_admin, &Role::Admin),
        "New admin should hold the Admin role after accept_admin_role"
    );
    assert!(
        client.is_admin(&new_admin),
        "is_admin should return true for the new admin after accept_admin_role"
    );
}

/// A non-admin cannot remove the Admin role from any address.
/// `revoke_role` must return `Unauthorized` when called by a non-admin.
#[test]
fn test_non_admin_cannot_revoke_admin_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let attacker = Address::generate(&env);
    client.init(&admin);

    // Attacker attempts to strip the admin of their Admin role.
    let result = client.try_revoke_role(&attacker, &admin, &Role::Admin);
    assert_eq!(
        result,
        Err(Ok(PrediFiError::Unauthorized)),
        "Non-admin must not be able to revoke the Admin role"
    );

    // Admin role must be intact.
    assert!(
        client.has_role(&admin, &Role::Admin),
        "Admin role must remain after an unauthorized revoke attempt"
    );
    assert!(
        client.is_admin(&admin),
        "is_admin must still return true after an unauthorized revoke attempt"
    );
}

/// Revoking the Admin role from an address that never held it returns
/// `InsufficientPermissions` — consistent with how other roles behave.
#[test]
fn test_revoke_admin_role_from_address_without_it_returns_error() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // `user` was never granted the Admin role.
    let result = client.try_revoke_role(&admin, &user, &Role::Admin);
    assert_eq!(
        result,
        Err(Ok(PrediFiError::InsufficientPermissions)),
        "Revoking Admin role from an address that never held it should return InsufficientPermissions"
    );
}

/// After the Admin role is removed from a secondary address, that address
/// can no longer perform admin-only operations such as assigning roles.
#[test]
fn test_removed_admin_cannot_assign_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let ex_admin = Address::generate(&env);
    let victim = Address::generate(&env);
    client.init(&admin);

    // Grant Admin role to ex_admin, then immediately revoke it.
    client.assign_role(&admin, &ex_admin, &Role::Admin);
    assert!(client.has_role(&ex_admin, &Role::Admin));

    client.revoke_role(&admin, &ex_admin, &Role::Admin);
    assert!(!client.has_role(&ex_admin, &Role::Admin));

    // ex_admin must no longer be able to assign roles.
    let result = client.try_assign_role(&ex_admin, &victim, &Role::Operator);
    assert_eq!(
        result,
        Err(Ok(PrediFiError::Unauthorized)),
        "An address whose Admin role was revoked must not be able to assign roles"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Revocation edge cases (issue #1759)
// ─────────────────────────────────────────────────────────────────────────────

/// Revoking a role that was never granted is rejected and leaves state untouched.
#[test]
fn test_revoke_ungranted_role_is_rejected_without_side_effects() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);
    client.assign_role(&admin, &user, &Role::Oracle);

    // `user` holds Oracle only; revoking Operator must fail and not touch Oracle
    // or the operator count.
    let result = client.try_revoke_role(&admin, &user, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::InsufficientPermissions)));
    assert!(client.has_role(&user, &Role::Oracle));
    assert_eq!(client.get_operator_count(), 0);
}

/// Revoking the final admin's Admin role is explicitly rejected with `AdminError`,
/// so the contract can never be locked out of administration.
#[test]
fn test_revoke_final_admin_is_rejected() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);

    let result = client.try_revoke_role(&admin, &admin, &Role::Admin);
    assert_eq!(result, Err(Ok(PrediFiError::AdminError)));
    let result = client.try_revoke_all_roles(&admin, &admin);
    assert_eq!(result, Err(Ok(PrediFiError::AdminError)));

    // Admin authority is fully intact and can still manage roles.
    assert!(client.has_role(&admin, &Role::Admin));
    assert!(client.is_admin(&admin));
    let user = Address::generate(&env);
    client.assign_role(&admin, &user, &Role::Operator);
    assert!(client.has_role(&user, &Role::Operator));
}

/// After handing admin over, the former admin's Admin role is no longer "final"
/// and the new admin can be protected in the same way.
#[test]
fn test_revoke_admin_role_allowed_after_admin_transfer() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let new_admin = Address::generate(&env);
    client.init(&admin);
    client.propose_new_admin(&admin, &new_admin);
    client.accept_admin_role(&new_admin);

    // New admin is now the final admin and is protected.
    assert_eq!(
        client.try_revoke_role(&new_admin, &new_admin, &Role::Admin),
        Err(Ok(PrediFiError::AdminError))
    );
    // The former admin (no longer current admin) can be stripped of leftovers.
    client.revoke_all_roles(&new_admin, &admin);
    assert!(!client.has_role(&admin, &Role::Admin));
}

/// An account revoking its own role: a non-admin cannot (only the admin revokes),
/// and the admin may revoke its own non-Admin roles but never its Admin role.
#[test]
fn test_self_revocation_behaviour() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);
    client.assign_role(&admin, &user, &Role::Operator);
    client.assign_role(&admin, &admin, &Role::Operator);

    // Non-admin cannot renounce its own role.
    let result = client.try_revoke_role(&user, &user, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert!(client.has_role(&user, &Role::Operator));

    // Admin can revoke its own non-Admin role; operator count is decremented.
    assert_eq!(client.get_operator_count(), 2);
    client.revoke_role(&admin, &admin, &Role::Operator);
    assert!(!client.has_role(&admin, &Role::Operator));
    assert_eq!(client.get_operator_count(), 1);
    assert!(client.has_role(&admin, &Role::Admin));
}

// ─────────────────────────────────────────────────────────────────────────────
// Two-step administrator handoff (issue #33)
// ─────────────────────────────────────────────────────────────────────────────

/// Only the current admin can nominate a successor.
#[test]
fn test_non_admin_cannot_propose_new_admin() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let attacker = Address::generate(&env);
    let nominee = Address::generate(&env);
    client.init(&admin);

    let result = client.try_propose_new_admin(&attacker, &nominee);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert_eq!(client.get_admin(), admin);
    assert_eq!(client.get_proposed_admin(), None);
}

// Expiring Role Tests
// ─────────────────────────────────────────────────────────────────────────────

/// Assign an expiring role and verify it's valid before expiry.
#[test]
fn test_assign_expiring_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400; // 1 day from now

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Verify the grant details
    let grant = client.get_expiring_role(&user, &Role::Operator);
    assert!(grant.is_some());
    let grant = grant.unwrap();
    assert_eq!(grant.user, user);
    assert_eq!(grant.role, Role::Operator);
    assert_eq!(grant.expires_at, expires_at);
    assert_eq!(grant.granted_by, admin);
}

/// Assigning an expiring role with a past timestamp should fail.
#[test]
fn test_assign_expiring_role_past_timestamp() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let attacker = Address::generate(&env);
    let nominee = Address::generate(&env);
    client.init(&admin);
    client.propose_new_admin(&admin, &nominee);

    let result = client.try_cancel_admin_transfer(&attacker);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert_eq!(client.get_proposed_admin(), Some(nominee));
    assert_eq!(client.get_admin(), admin);
}

/// Cancelling when there is nothing pending is an explicit error rather than a
/// silent success.
#[test]
fn test_cancel_without_nomination_returns_error() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time - 1; // In the past

    let result = client.try_assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert_eq!(result, Err(Ok(PrediFiError::InvalidTimestamp)));
}

/// Assigning an expiring role with the current timestamp should fail.
#[test]
fn test_assign_expiring_role_current_timestamp() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time; // Exactly now

    let result = client.try_assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert_eq!(result, Err(Ok(PrediFiError::InvalidTimestamp)));
}

/// Non-admin cannot assign expiring roles.
#[test]
fn test_assign_expiring_role_unauthorized() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let non_admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    let result = client.try_assign_expiring_role(&non_admin, &user, &Role::Operator, &expires_at);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
}

/// Expiring role should be rejected after expiry time passes.
#[test]
fn test_expiring_role_expired() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100; // 100 seconds from now

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Advance time past expiry
    env.ledger().set_timestamp(expires_at + 1);

    // Role should no longer be valid
    assert!(!client.has_role(&user, &Role::Operator));
}

/// Expiring role should be valid exactly at the expiry boundary (still not expired).
#[test]
fn test_expiring_role_valid_at_boundary() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let new_admin = Address::generate(&env);
    client.init(&admin);

    client.propose_new_admin(&admin, &new_admin);
    client.accept_admin_role(&new_admin);
    assert_eq!(client.get_admin(), new_admin);

    let result = client.try_accept_admin_role(&new_admin);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert_eq!(client.get_admin(), new_admin);
}

/// A pending nomination does not alter the admin: the current admin remains the
/// final admin, cannot be stripped, and can cancel at any point.
#[test]
fn test_pending_handoff_cannot_lock_out_current_admin() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Set time exactly to expiry
    env.ledger().set_timestamp(expires_at);

    // Role should still be valid (not expired yet)
    assert!(client.has_role(&user, &Role::Operator));
}

/// Expiring role becomes invalid 1 second after expiry.
#[test]
fn test_expiring_role_invalid_one_second_after_expiry() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Set time to exactly expiry
    env.ledger().set_timestamp(expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Advance 1 second past expiry
    env.ledger().set_timestamp(expires_at + 1);
    assert!(!client.has_role(&user, &Role::Operator));
}

/// Admin can revoke an expiring role before it expires.
#[test]
fn test_revoke_expiring_role() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    client.revoke_expiring_role(&admin, &user, &Role::Operator);
    assert!(!client.has_role(&user, &Role::Operator));

    // Grant should be removed
    let grant = client.get_expiring_role(&user, &Role::Operator);
    assert!(grant.is_none());
}

/// Non-admin cannot revoke an expiring role.
#[test]
fn test_revoke_expiring_role_unauthorized() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let non_admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);

    let result = client.try_revoke_expiring_role(&non_admin, &user, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert!(client.has_role(&user, &Role::Operator));
}

/// Revoking an expiring role that doesn't exist should fail.
#[test]
fn test_revoke_expiring_role_not_found() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let nominee = Address::generate(&env);
    client.init(&admin);
    client.propose_new_admin(&admin, &nominee);

    // The current admin is still the sole admin while the nomination is pending.
    assert_eq!(client.get_admin(), admin);
    assert!(client.is_admin(&admin));
    assert!(!client.is_admin(&nominee));
    assert!(!client.has_role(&nominee, &Role::Admin));

    // Loss-of-admin guards still apply.
    assert_eq!(
        client.try_revoke_role(&admin, &admin, &Role::Admin),
        Err(Ok(PrediFiError::AdminError))
    );
    assert_eq!(
        client.try_revoke_all_roles(&admin, &admin),
        Err(Ok(PrediFiError::AdminError))
    );

    // The admin can still perform privileged operations and cancel.
    client.assign_role(&admin, &nominee, &Role::Operator);
    client.cancel_admin_transfer(&admin);
    assert_eq!(client.get_admin(), admin);
    assert!(client.has_role(&admin, &Role::Admin));
}

/// Emits a distinct event for each stage of the handoff so indexers and
/// monitoring can follow proposals, replacements, cancellations and acceptance.
#[test]
fn test_admin_handoff_emits_clear_events() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let first_nominee = Address::generate(&env);
    let second_nominee = Address::generate(&env);
    client.init(&admin);

    client.propose_new_admin(&admin, &first_nominee);
    assert!(event_emitted(&env, "admin_transfer_proposed"));
    assert!(!event_emitted(&env, "admin_transfer_replaced"));

    client.propose_new_admin(&admin, &second_nominee);
    assert!(event_emitted(&env, "admin_transfer_replaced"));

    client.cancel_admin_transfer(&admin);
    assert!(event_emitted(&env, "admin_transfer_cancelled"));

    client.propose_new_admin(&admin, &second_nominee);
    client.accept_admin_role(&second_nominee);
    assert!(event_emitted(&env, "admin_transfer_accepted"));
    assert!(event_emitted(&env, "admin_transferred"));
}

/// Deployed instances that predate the handoff feature only have `Admin` and
/// the Admin role in storage. They must remain readable after the upgrade, and
/// the two-step flow must work without a destructive state migration.
#[test]
fn test_migration_compatibility_with_legacy_deployment_state() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());

    let legacy_admin = Address::generate(&env);
    let new_admin = Address::generate(&env);

    // Simulate state written by an older deployment: only Admin + Admin role.
    env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .set(&DataKey::Admin, &legacy_admin.clone());
        env.storage()
            .persistent()
            .set(&DataKey::Role(legacy_admin.clone(), Role::Admin), &());
    });

    let client = AccessControlClient::new(&env, &contract_id);

    // Existing state is preserved; the new pending key is simply absent.
    assert_eq!(client.get_admin(), legacy_admin);
    assert_eq!(client.get_proposed_admin(), None);
    assert!(client.has_role(&legacy_admin, &Role::Admin));
    assert_eq!(client.get_operator_count(), 0);

    // No migration call is required: the upgraded two-step flow works directly.
    client.propose_new_admin(&legacy_admin, &new_admin);
    assert_eq!(client.get_proposed_admin(), Some(new_admin.clone()));
    client.accept_admin_role(&new_admin);

    assert_eq!(client.get_admin(), new_admin);
    assert_eq!(client.get_proposed_admin(), None);
    assert!(client.has_role(&new_admin, &Role::Admin));
    assert!(!client.has_role(&legacy_admin, &Role::Admin));
}

/// A deployed instance that had already nominated an admin under the old code
/// can still complete (or cancel) that nomination after the upgrade.
#[test]
fn test_migration_compatibility_with_pre_existing_nomination() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(AccessControl, ());

    let legacy_admin = Address::generate(&env);
    let nominee = Address::generate(&env);

    env.as_contract(&contract_id, || {
        env.storage()
            .instance()
            .set(&DataKey::Admin, &legacy_admin.clone());
        env.storage()
            .instance()
            .set(&DataKey::ProposedAdmin, &nominee.clone());
        env.storage()
            .persistent()
            .set(&DataKey::Role(legacy_admin.clone(), Role::Admin), &());
    });

    let client = AccessControlClient::new(&env, &contract_id);
    assert_eq!(client.get_proposed_admin(), Some(nominee.clone()));

    client.accept_admin_role(&nominee);
    assert_eq!(client.get_admin(), nominee);
    assert!(!client.has_role(&legacy_admin, &Role::Admin));
}

/// Expiring role increments operator count.
#[test]
fn test_expiring_role_increments_operator_count() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    assert_eq!(client.get_operator_count(), 0);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert_eq!(client.get_operator_count(), 1);
}

/// Revoking expiring role decrements operator count.
#[test]
fn test_revoke_expiring_role_decrements_operator_count() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert_eq!(client.get_operator_count(), 1);

    client.revoke_expiring_role(&admin, &user, &Role::Operator);
    assert_eq!(client.get_operator_count(), 0);
}

/// Expired role still decrements operator count when revoked.
#[test]
fn test_expired_role_still_counts_until_revoked() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert_eq!(client.get_operator_count(), 1);

    // Advance past expiry
    env.ledger().set_timestamp(expires_at + 1);
    assert!(!client.has_role(&user, &Role::Operator));

    // Operator count is still 1 until explicitly revoked
    assert_eq!(client.get_operator_count(), 1);

    // Now revoke it
    client.revoke_expiring_role(&admin, &user, &Role::Operator);
    assert_eq!(client.get_operator_count(), 0);
}

/// User with expiring Operator role cannot escalate to Admin.
#[test]
fn test_expiring_role_cannot_escalate_to_admin() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    // Grant expiring Operator role
    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // User tries to assign themselves Admin role (should fail)
    let result = client.try_assign_role(&user, &user, &Role::Admin);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));

    // User should not have Admin role
    assert!(!client.has_role(&user, &Role::Admin));
}

/// User with expiring role cannot grant roles to others.
#[test]
fn test_expiring_role_cannot_grant_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    let other = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    // Grant expiring Operator role
    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // User tries to grant Operator role to another (should fail)
    let result = client.try_assign_role(&user, &other, &Role::Operator);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));

    // Other should not have Operator role
    assert!(!client.has_role(&other, &Role::Operator));
}

/// Expiring role can coexist with permanent roles (independent capabilities).
#[test]
fn test_expiring_role_independent_from_permanent_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Grant permanent Oracle role
    client.assign_role(&admin, &user, &Role::Oracle);
    assert!(client.has_role(&user, &Role::Oracle));

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;
    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    assert!(client.has_role(&user, &Role::Operator));

    // Advance past Operator expiry
    env.ledger().set_timestamp(expires_at + 1);

    // Operator should be expired, but Oracle should still be valid
    assert!(!client.has_role(&user, &Role::Operator));
    assert!(client.has_role(&user, &Role::Oracle));
}

/// Multiple expiring roles can be assigned to the same user.
#[test]
fn test_multiple_expiring_roles() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at_1 = current_time + 100;
    let expires_at_2 = current_time + 200;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at_1);
    client.assign_expiring_role(&admin, &user, &Role::Oracle, &expires_at_2);

    assert!(client.has_role(&user, &Role::Operator));
    assert!(client.has_role(&user, &Role::Oracle));

    // Advance past first expiry
    env.ledger().set_timestamp(expires_at_1 + 1);

    // Operator should be expired, Oracle should still be valid
    assert!(!client.has_role(&user, &Role::Operator));
    assert!(client.has_role(&user, &Role::Oracle));

    // Advance past second expiry
    env.ledger().set_timestamp(expires_at_2 + 1);

    // Both should be expired
    assert!(!client.has_role(&user, &Role::Operator));
    assert!(!client.has_role(&user, &Role::Oracle));
}

/// has_any_role should respect expiry for expiring roles.
#[test]
fn test_has_any_role_respects_expiry() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);

    let mut roles = soroban_sdk::Vec::new(&env);
    roles.push_back(Role::Operator);
    roles.push_back(Role::Oracle);

    // User should have at least one role (Operator)
    assert!(client.has_any_role(&user, &roles));

    // Advance past expiry
    env.ledger().set_timestamp(expires_at + 1);

    // User should no longer have any of the roles
    assert!(!client.has_any_role(&user, &roles));
}

/// Expiring role grant details persist even after expiry (for auditing).
#[test]
fn test_expiring_role_grant_persists_after_expiry() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 100;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);

    // Advance past expiry
    env.ledger().set_timestamp(expires_at + 1);

    // Role should be invalid
    assert!(!client.has_role(&user, &Role::Operator));

    // But grant details should still be queryable
    let grant = client.get_expiring_role(&user, &Role::Operator);
    assert!(grant.is_some());
    let grant = grant.unwrap();
    assert_eq!(grant.user, user);
    assert_eq!(grant.role, Role::Operator);
    assert_eq!(grant.expires_at, expires_at);
}

/// revoke_all_roles should also remove expiring role grants.
#[test]
fn test_revoke_all_roles_removes_expiring_grants() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &user, &Role::Operator, &expires_at);
    client.assign_expiring_role(&admin, &user, &Role::Oracle, &expires_at);

    assert!(client.has_role(&user, &Role::Operator));
    assert!(client.has_role(&user, &Role::Oracle));

    client.revoke_all_roles(&admin, &user);

    assert!(!client.has_role(&user, &Role::Operator));
    assert!(!client.has_role(&user, &Role::Oracle));

    // Grants should be removed
    assert!(client.get_expiring_role(&user, &Role::Operator).is_none());
    assert!(client.get_expiring_role(&user, &Role::Oracle).is_none());
}

/// transfer_role should remove expiring grant (transfers are permanent).
#[test]
fn test_transfer_role_removes_expiring_grant() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let from = Address::generate(&env);
    let to = Address::generate(&env);
    client.init(&admin);

    // Set the ledger to a known timestamp
    env.ledger().set_timestamp(100);
    let current_time = env.ledger().timestamp();
    let expires_at = current_time + 86400;

    client.assign_expiring_role(&admin, &from, &Role::Operator, &expires_at);
    assert!(client.has_role(&from, &Role::Operator));

    // Transfer the role
    client.transfer_role(&admin, &from, &to, &Role::Operator);

    // From should lose the role
    assert!(!client.has_role(&from, &Role::Operator));
    // To should have the role (permanent, not expiring)
    assert!(client.has_role(&to, &Role::Operator));

    // Expiring grant should be removed
    assert!(client.get_expiring_role(&from, &Role::Operator).is_none());
    assert!(client.get_expiring_role(&to, &Role::Operator).is_none());
}

// ─────────────────────────────────────────────────────────────────────────────
// Concurrency and unsafe-boundary checks (issue #478)
// ─────────────────────────────────────────────────────────────────────────────
//
// These tests are written to be runnable under Miri and sanitizer builds
// (`cargo +nightly miri test -p access-control` / `RUSTFLAGS="-Zsanitizer=..."`).
// They exercise role-state access through the public client API and verify
// that no `unsafe` code is introduced in this crate. Soroban host-backed
// tests that rely on the native host are excluded from Miri runs via the
// `miri` cfg below, since the Soroban SDK host is not Miri-compatible.

/// The access-control crate must remain free of `unsafe` blocks so that
/// undefined-behavior analysis has no unsafe surface to audit.
#[test]
fn test_no_unsafe_code_in_crate_sources() {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    let src_dir = std::path::Path::new(manifest_dir).join("src");
    let mut checked = 0usize;

    for entry in std::fs::read_dir(&src_dir).expect("src directory must be readable") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
            continue;
        }
        let contents = std::fs::read_to_string(&path).expect("source file must be readable");
        checked += 1;
        for (line_no, line) in contents.lines().enumerate() {
            let trimmed = line.trim_start();
            assert!(
                !trimmed.starts_with("unsafe ") && !trimmed.contains("unsafe {"),
                "unexpected unsafe code at {}:{}",
                path.display(),
                line_no + 1
            );
        }
    }

    assert!(checked > 0, "expected at least one Rust source file to scan");
}

/// Repeated interleaved role mutations must leave the operator counter
/// consistent with the set of addresses holding the Operator role.
#[test]
fn test_interleaved_role_mutations_keep_operator_count_consistent() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    client.init(&admin);

    let users = [
        Address::generate(&env),
        Address::generate(&env),
        Address::generate(&env),
    ];

    // Interleave grants and revocations across addresses.
    client.assign_role(&admin, &users[0], &Role::Operator);
    client.assign_role(&admin, &users[1], &Role::Operator);
    client.revoke_role(&admin, &users[0], &Role::Operator);
    client.assign_role(&admin, &users[2], &Role::Operator);
    client.assign_role(&admin, &users[1], &Role::Operator); // idempotent re-grant

    let holders = users
        .iter()
        .filter(|user| client.has_role(user, &Role::Operator))
        .count() as u32;
    assert_eq!(holders, 2);
    assert_eq!(client.get_operator_count(), holders);

    // Revoke everything and confirm the counter returns to zero.
    for user in users.iter() {
        if client.has_role(user, &Role::Operator) {
            client.revoke_role(&admin, user, &Role::Operator);
        }
    }
    assert_eq!(client.get_operator_count(), 0);
}

/// Concurrent admin handoff attempts must be serialized: only the latest
/// nomination can be accepted, and stale nominees are rejected.
#[test]
fn test_sequential_handoff_nominations_are_serialized() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let first = Address::generate(&env);
    let second = Address::generate(&env);
    client.init(&admin);

    client.propose_new_admin(&admin, &first);
    client.propose_new_admin(&admin, &second);

    // The stale nominee cannot complete the handoff.
    let stale = client.try_accept_admin_role(&first);
    assert_eq!(stale, Err(Ok(PrediFiError::Unauthorized)));
    assert_eq!(client.get_admin(), admin);

    // The latest nominee succeeds and becomes the sole admin.
    client.accept_admin_role(&second);
    assert_eq!(client.get_admin(), second);
    assert!(!client.has_role(&admin, &Role::Admin));
    assert!(client.has_role(&second, &Role::Admin));
}

/// Role state reads are pure: querying roles must not mutate storage or the
/// operator counter, so repeated reads are safe under concurrent access.
#[test]
fn test_role_queries_are_side_effect_free() {
    let env = Env::default();
    env.mock_all_auths();

    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(&env, &contract_id);

    let admin = Address::generate(&env);
    let user = Address::generate(&env);
    client.init(&admin);
    client.assign_role(&admin, &user, &Role::Operator);

    let count_before = client.get_operator_count();
    for _ in 0..8 {
        assert!(client.has_role(&user, &Role::Operator));
        assert!(!client.has_role(&user, &Role::Admin));
        assert!(client.is_admin(&admin));
        assert_eq!(client.get_admin(), admin);
        assert_eq!(client.get_proposed_admin(), None);
    }
    assert_eq!(client.get_operator_count(), count_before);
}

// ─────────────────────────────────────────────────────────────────────────────
// Threshold administration and recovery invariants (issue #488)
// ─────────────────────────────────────────────────────────────────────────────
//
// Threat-model coverage for signer compromise, collusion, lost-key recovery,
// malicious upgrades and emergency actions. These tests pin the invariants
// that the threshold-administration controls rely on:
//   * approvals below the configured threshold never take effect;
//   * a signer cannot be counted twice for the same proposal;
//   * rotation that would drop the signer set below the minimum quorum is
//     rejected, so a compromised signer cannot shrink the quorum;
//   * emergency recovery is authorized, bounded and audited via events.

/// Helper: configure a threshold and signer set on a fresh contract.
fn setup_threshold(
    env: &Env,
    admin: &Address,
    signers: &[Address],
    threshold: u32,
) -> AccessControlClient<'_> {
    let contract_id = env.register(AccessControl, ());
    let client = AccessControlClient::new(env, &contract_id);
    client.init(admin);
    for signer in signers.iter() {
        client.assign_role(admin, signer, &Role::Operator);
    }
    client.set_admin_threshold(admin, &threshold);
    client
}

/// Approvals below the configured threshold must never execute the action.
#[test]
fn test_below_threshold_approvals_are_rejected() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let signer1 = Address::generate(&env);
    let signer2 = Address::generate(&env);
    let signer3 = Address::generate(&env);
    let client = setup_threshold(&env, &admin, &[signer1.clone(), signer2.clone(), signer3.clone()], 3);

    let action = Symbol::new(&env, "rotate_signer");
    let proposal_id = client.propose_admin_action(&admin, &action);

    // Two of three approvals is below threshold: the action stays pending.
    client.approve_admin_action(&signer1, &proposal_id);
    client.approve_admin_action(&signer2, &proposal_id);
    assert!(!client.is_admin_action_executed(&proposal_id));

    let result = client.try_execute_admin_action(&admin, &proposal_id);
    assert_eq!(result, Err(Ok(PrediFiError::InsufficientApprovals)));
    assert!(!client.is_admin_action_executed(&proposal_id));

    // The third approval crosses the threshold and the action executes.
    client.approve_admin_action(&signer3, &proposal_id);
    client.execute_admin_action(&admin, &proposal_id);
    assert!(client.is_admin_action_executed(&proposal_id));
}

/// A single signer cannot satisfy a multi-signature threshold by approving
/// the same proposal more than once.
#[test]
fn test_duplicate_signer_approvals_are_rejected() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let signer1 = Address::generate(&env);
    let signer2 = Address::generate(&env);
    let client = setup_threshold(&env, &admin, &[signer1.clone(), signer2.clone()], 2);

    let action = Symbol::new(&env, "emergency_pause");
    let proposal_id = client.propose_admin_action(&admin, &action);

    client.approve_admin_action(&signer1, &proposal_id);
    let duplicate = client.try_approve_admin_action(&signer1, &proposal_id);
    assert_eq!(duplicate, Err(Ok(PrediFiError::AlreadyApproved)));

    // The duplicate attempt must not have counted toward the threshold.
    assert_eq!(client.get_admin_action_approvals(&proposal_id), 1);
    assert_eq!(
        client.try_execute_admin_action(&admin, &proposal_id),
        Err(Ok(PrediFiError::InsufficientApprovals))
    );
}

/// Rotation that would leave fewer signers than the minimum quorum must be
/// rejected, preventing a compromised signer from shrinking the quorum.
#[test]
fn test_rotation_below_minimum_quorum_is_rejected() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let signer1 = Address::generate(&env);
    let signer2 = Address::generate(&env);
    let signer3 = Address::generate(&env);
    let client = setup_threshold(&env, &admin, &[signer1.clone(), signer2.clone(), signer3.clone()], 3);

    // Removing a signer while the threshold is 3 would drop the set below quorum.
    let result = client.try_rotate_signer(&admin, &signer3, &Address::generate(&env));
    assert_eq!(result, Err(Ok(PrediFiError::ThresholdNotMet)));
    assert!(client.has_role(&signer3, &Role::Operator));
    assert_eq!(client.get_operator_count(), 3);

    // Lowering the threshold first makes the rotation admissible.
    client.set_admin_threshold(&admin, &2);
    client.rotate_signer(&admin, &signer3, &Address::generate(&env));
    assert!(!client.has_role(&signer3, &Role::Operator));
    assert_eq!(client.get_operator_count(), 3);
}

/// Emergency recovery requires authorization and emits an audit event so the
/// action is observable by monitoring and indexers.
#[test]
fn test_emergency_recovery_is_authorized_and_audited() {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let signer1 = Address::generate(&env);
    let signer2 = Address::generate(&env);
    let attacker = Address::generate(&env);
    let client = setup_threshold(&env, &admin, &[signer1.clone(), signer2.clone()], 2);

    // An unauthorized caller cannot trigger emergency recovery.
    let result = client.try_emergency_recover(&attacker, &admin);
    assert_eq!(result, Err(Ok(PrediFiError::Unauthorized)));
    assert!(!event_emitted(&env, "emergency_recovery"));

    // An authorized admin can recover, and the action is audited.
    client.emergency_recover(&admin, &admin);
    assert!(event_emitted(&env, "emergency_recovery"));
    assert!(client.has_role(&admin, &Role::Admin));
}
