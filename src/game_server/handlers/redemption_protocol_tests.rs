
fn redeem_test_card(server: &GameServer, instance: i32) -> Result<crate::database::repositories::card_assault::RedeemCreditResult, ProcessPacketError> {
    edit_player(server, 1, |player| crate::card_assault::redemption::redeem_locked(1, player, instance, 100024050, server))
}

#[test]
fn tcg_receipt_response_loss_preserves_later_purchase_and_awards_once() {
    for commit_before_error in [false, true] {
        let api = MockApi::new();
        let server = server(&api, 28001);
        {
            let mut state = api.state.lock().unwrap();
            state.fail_tcg_before = !commit_before_error;
            state.fail_tcg_after = commit_before_error;
        }
        assert!(redeem_test_card(&server, 701).is_err());
        assert_eq!(edit_player(&server, 1, |p| p.credits), 1000);
        edit_player(&server, 1, |p| p.credits -= 100);
        persist_player_credits(1, &server);
        assert_eq!(edit_player(&server, 1, |p| p.credits), 1400);
        assert_eq!(api.state.lock().unwrap().balance, 1400);
        assert_eq!(api.state.lock().unwrap().credit_claims.len(), 1);
        assert!(redeem_test_card(&server, 701).unwrap().replayed);
        assert_eq!(api.state.lock().unwrap().balance, 1400);
        assert!(!api.state.lock().unwrap().credit_writes.contains(&900), "Never persist the stale pre-receipt wallet");
    }
}

#[test]
fn tcg_unresolved_receipt_blocks_stale_wallet_writes() {
    let api = MockApi::new();
    let server = server(&api, 28001);
    api.state.lock().unwrap().fail_tcg_after = true;
    assert!(redeem_test_card(&server, 702).is_err());
    edit_player(&server, 1, |p| p.credits -= 100);
    for _ in 0..2 {
        api.state.lock().unwrap().fail_tcg_before = true;
        persist_player_credits(1, &server);
        assert_eq!(api.state.lock().unwrap().balance, 1500);
        assert_eq!(api.state.lock().unwrap().credit_writes, vec![1000]);
    }
    persist_player_credits(1, &server);
    assert_eq!(api.state.lock().unwrap().balance, 1400);
}

#[test]
fn tcg_lost_reconciliation_reply_does_not_add_receipt_twice() {
    let api = MockApi::new();
    let server = server(&api, 28001);
    api.state.lock().unwrap().fail_tcg_after = true;
    assert!(redeem_test_card(&server, 703).is_err());
    edit_player(&server, 1, |p| p.credits -= 100);
    api.state.lock().unwrap().fail_credit_write_after = true;
    persist_player_credits(1, &server);
    assert_eq!(edit_player(&server, 1, |p| p.credits), 1400);
    assert_eq!(api.state.lock().unwrap().balance, 1400);
    edit_player(&server, 1, |p| p.credits -= 50);
    persist_player_credits(1, &server);
    assert_eq!(edit_player(&server, 1, |p| p.credits), 1350);
    assert_eq!(api.state.lock().unwrap().balance, 1350);
    assert_eq!(api.state.lock().unwrap().credit_claims.len(), 1);
}

#[test]
fn tcg_lost_reply_for_already_redeemed_card_cannot_grant_again() {
    let api = MockApi::new();
    let server = server(&api, 28001);
    assert_eq!(redeem_test_card(&server, 704).unwrap().credits, 1500);

    edit_player(&server, 1, |p| p.pending_tcg_redemption = None);
    api.state.lock().unwrap().fail_tcg_after = true;
    assert!(redeem_test_card(&server, 704).is_err());
    edit_player(&server, 1, |p| p.credits -= 100);
    persist_player_credits(1, &server);
    assert_eq!(edit_player(&server, 1, |p| p.credits), 1400);
    assert_eq!(api.state.lock().unwrap().balance, 1400);
    assert_eq!(api.state.lock().unwrap().credit_claims.len(), 1);
}

#[test]
fn tcg_receipt_is_resolved_before_world_orb_and_daily_credit_writes() {
    let api = MockApi::new();
    let server = server(&api, 28001);
    api.state.lock().unwrap().fail_tcg_after = true;
    assert!(redeem_test_card(&server, 705).is_err());
    let orb = test_orb(&server, 25);
    super::super::zone::interact_with_character(1, orb, &server).unwrap();
    assert_eq!(api.state.lock().unwrap().balance, 1525);
    send(&server, 28001, "OnConnectMsg").unwrap();
    send(&server, 28001, "OnRequestNewQuestion").unwrap();
    send(&server, 28001, "OnWheelSpinRequestMsg").unwrap();
    let state = api.state.lock().unwrap();
    let daily = state.claims[&28001].1;
    assert_eq!(state.balance, 1525 + daily);
    assert_eq!(edit_player(&server, 1, |p| p.credits), state.balance as u32);
}
