//! Pure/default-OFF Freeport escrow transition planner.
use crate::DisputeDecisionV1;
use sha2::{Digest, Sha256};

pub const PROPOSED_MAX_FEE_BPS: u16 = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Listed { stock: u64 },
    Reserved { qty: u64, expires: u64 },
    Funded { qty: u64, amount: u64, deadline: u64 },
    Delivered { qty: u64, amount: u64, commitment: [u8; 32], deadline: u64 },
    Disputed { qty: u64, amount: u64, case: [u8; 32], claimant_is_buyer: bool },
    Settled, Refunded, Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order { pub id: [u8; 32], pub buyer: String, pub seller: String, pub state: State, pub consumed_nonce: u64 }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Reserve { qty: u64, expires: u64 }, Fund { amount: u64, deadline: u64 },
    Deliver { commitment: [u8; 32], deadline: u64 }, Accept,
    OpenDispute { case: [u8; 32] }, Resolve { case: [u8; 32], decision: DisputeDecisionV1 },
    Timeout, Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum AuthorizedRole { Buyer, Seller, EitherParty, ProtocolOutcome }
pub fn required_role(action: &Action) -> AuthorizedRole { match action { Action::Reserve{..}|Action::Fund{..}|Action::Accept => AuthorizedRole::Buyer, Action::Deliver{..} => AuthorizedRole::Seller, Action::OpenDispute{..}|Action::Cancel|Action::Timeout => AuthorizedRole::EitherParty, Action::Resolve{..} => AuthorizedRole::ProtocolOutcome } }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Context { pub actor: String, pub epoch: u64, pub nonce: u64, pub fee_bps: u16, pub fee_effective_epoch: u64, pub protocol_outcome: bool }

/// All balance and inventory mutations must be committed atomically.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan { pub next: State, pub buyer_delta: i128, pub seller_delta: i128, pub treasury_delta: i128, pub escrow_delta: i128, pub inventory_delta: i64, pub nonce: u64 }

pub fn apply(o: &Order, a: Action, c: &Context) -> Result<Plan, &'static str> {
    if c.nonce != o.consumed_nonce.checked_add(1).ok_or("nonce overflow")? { return Err("nonce replay"); }
    let buyer = c.actor == o.buyer; let seller = c.actor == o.seller;
    let mut p = Plan { next: o.state.clone(), buyer_delta: 0, seller_delta: 0, treasury_delta: 0, escrow_delta: 0, inventory_delta: 0, nonce: c.nonce };
    p.next = match (&o.state, a) {
        (State::Listed { stock }, Action::Reserve { qty, expires }) if buyer && qty > 0 && qty <= *stock && expires > c.epoch => { p.inventory_delta = -(qty as i64); State::Reserved { qty, expires } },
        (State::Reserved { qty, expires }, Action::Fund { amount, deadline }) if buyer && c.epoch <= *expires && amount > 0 && deadline > c.epoch => { p.buyer_delta -= amount as i128; p.escrow_delta += amount as i128; State::Funded { qty: *qty, amount, deadline } },
        (State::Funded { qty, amount, deadline }, Action::Deliver { commitment, deadline: next }) if seller && c.epoch <= *deadline && commitment != [0; 32] && next > c.epoch => State::Delivered { qty: *qty, amount: *amount, commitment, deadline: next },
        (State::Delivered { amount, .. }, Action::Accept) if buyer => { if c.epoch < c.fee_effective_epoch || c.fee_bps > PROPOSED_MAX_FEE_BPS { return Err("invalid effective fee"); } let fee = *amount as u128 * c.fee_bps as u128 / 10_000; p.escrow_delta -= *amount as i128; p.seller_delta += (*amount as u128 - fee) as i128; p.treasury_delta += fee as i128; State::Settled },
        (State::Funded { qty, amount, .. } | State::Delivered { qty, amount, .. }, Action::OpenDispute { case }) if (buyer || seller) && case != [0; 32] => State::Disputed { qty: *qty, amount: *amount, case, claimant_is_buyer: buyer },
        (State::Disputed { qty, amount, case, claimant_is_buyer }, Action::Resolve { case: supplied, decision }) if supplied == *case && c.protocol_outcome => { let buyer_wins = match decision { DisputeDecisionV1::Claimant => *claimant_is_buyer, DisputeDecisionV1::Respondent => !*claimant_is_buyer, _ => return Err("non-final dispute outcome") }; p.escrow_delta -= *amount as i128; if buyer_wins { p.buyer_delta += *amount as i128; p.inventory_delta += *qty as i64; State::Refunded } else { p.seller_delta += *amount as i128; State::Settled } },
        (State::Funded { qty, amount, deadline } | State::Delivered { qty, amount, deadline, .. }, Action::Timeout) if (buyer || seller) && c.epoch > *deadline => { p.escrow_delta -= *amount as i128; p.buyer_delta += *amount as i128; p.inventory_delta += *qty as i64; State::Refunded },
        (State::Reserved { qty, .. }, Action::Cancel) if buyer || seller => { p.inventory_delta += *qty as i64; State::Cancelled },
        (State::Funded { qty, amount, .. }, Action::Cancel) if buyer || seller => { p.escrow_delta -= *amount as i128; p.buyer_delta += *amount as i128; p.inventory_delta += *qty as i64; State::Refunded },
        _ => return Err("invalid transition or role"),
    };
    if p.buyer_delta + p.seller_delta + p.treasury_delta + p.escrow_delta != 0 { return Err("non-conserving plan"); }
    Ok(p)
}
pub fn outcome_id(o: &Order, p: &Plan) -> [u8; 32] { Sha256::digest(format!("HONE:FREEPORT:ESCROW:V1:{o:?}:{p:?}").as_bytes()).into() }

#[cfg(test)] mod tests {
    use super::*;
    fn order(state: State) -> Order { Order { id: [1;32], buyer:"buyer".into(), seller:"seller".into(), state, consumed_nonce:0 } }
    fn cx(actor:&str, epoch:u64) -> Context { Context { actor:actor.into(), epoch, nonce:1, fee_bps:500, fee_effective_epoch:0, protocol_outcome:false } }
    fn conserve(p:&Plan){ assert_eq!(p.buyer_delta+p.seller_delta+p.treasury_delta+p.escrow_delta,0); }
    #[test] fn happy_path_transition_matrix_and_conservation(){ let r=apply(&order(State::Listed{stock:2}),Action::Reserve{qty:1,expires:5},&cx("buyer",1)).unwrap();assert_eq!(r.inventory_delta,-1);let f=apply(&order(r.next),Action::Fund{amount:1000,deadline:8},&cx("buyer",2)).unwrap();conserve(&f);let d=apply(&order(f.next),Action::Deliver{commitment:[2;32],deadline:9},&cx("seller",3)).unwrap();let s=apply(&order(d.next),Action::Accept,&cx("buyer",4)).unwrap();conserve(&s);assert_eq!((s.seller_delta,s.treasury_delta),(950,50)); }
    #[test] fn every_refund_path_restores_inventory_and_conserves(){ for state in [State::Funded{qty:2,amount:100,deadline:5},State::Delivered{qty:2,amount:100,commitment:[2;32],deadline:5}] { let p=apply(&order(state),Action::Timeout,&cx("buyer",6)).unwrap();conserve(&p);assert_eq!((p.buyer_delta,p.escrow_delta,p.inventory_delta),(100,-100,2)); } let p=apply(&order(State::Funded{qty:2,amount:100,deadline:5}),Action::Cancel,&cx("seller",2)).unwrap();conserve(&p);assert_eq!(p.inventory_delta,2); }
    #[test] fn dispute_race_is_single_transition_and_typed_nonfinal_cannot_settle(){ let base=order(State::Delivered{qty:1,amount:100,commitment:[2;32],deadline:9});let opened=apply(&base,Action::OpenDispute{case:[3;32]},&cx("buyer",2)).unwrap();assert!(apply(&order(opened.next.clone()),Action::Accept,&cx("buyer",2)).is_err());let mut pc=cx("protocol",3);pc.protocol_outcome=true;assert!(apply(&order(opened.next.clone()),Action::Resolve{case:[3;32],decision:DisputeDecisionV1::TieNonFinal},&pc).is_err());let p=apply(&order(opened.next),Action::Resolve{case:[3;32],decision:DisputeDecisionV1::Claimant},&pc).unwrap();conserve(&p);assert_eq!(p.next,State::Refunded); }
    #[test] fn role_nonce_fee_deadline_and_commitment_adversaries_fail(){ assert!(apply(&order(State::Listed{stock:1}),Action::Reserve{qty:1,expires:5},&cx("seller",1)).is_err());let mut c=cx("buyer",1);c.nonce=0;assert!(apply(&order(State::Listed{stock:1}),Action::Reserve{qty:1,expires:5},&c).is_err());assert!(apply(&order(State::Funded{qty:1,amount:1,deadline:5}),Action::Deliver{commitment:[0;32],deadline:8},&cx("seller",2)).is_err());let mut c=cx("buyer",2);c.fee_bps=1001;assert!(apply(&order(State::Delivered{qty:1,amount:1,commitment:[2;32],deadline:5}),Action::Accept,&c).is_err()); }
    #[test] fn terminal_states_reject_all_actions(){ for s in [State::Settled,State::Refunded,State::Cancelled] { assert!(apply(&order(s),Action::Cancel,&cx("buyer",1)).is_err()); } }
    #[test] fn role_matrix_is_explicit(){ assert_eq!(required_role(&Action::Accept),AuthorizedRole::Buyer);assert_eq!(required_role(&Action::Deliver{commitment:[1;32],deadline:1}),AuthorizedRole::Seller);assert_eq!(required_role(&Action::Resolve{case:[1;32],decision:DisputeDecisionV1::Claimant}),AuthorizedRole::ProtocolOutcome); }
}
