//! sync 1ec11db (Toly's ForceClosePair `eff > 0` guard and his CLI's stuck pair wind-down;
//! a29033c K3'' / percolator-prog #815), E3: a Recovery pair close (wrapper tag 64 ->
//! `force_close_recovery_pair_not_atomic`) whose landed quantity
//! `min(request, eff_a, eff_b, oi_eff_long, oi_eff_short)` is zero is refused as
//! `NonProgress` and writes nothing: market header, asset slot and both accounts are
//! byte-identical after the call (the engine call itself, not a rolled-back transaction).
//!
//! The zero comes from either an exhausted side (its effective OI is 0 while a leg is still
//! attached) or a prior-reset obligation leg (effective quantity 0 by definition), in either
//! account order and for the smallest and the unbounded work budget. The obligation cases
//! include the state measured in percolator-prog #815 (obligation side OI 0, the opposite
//! long still open) and a superset with that side's OI left positive.
//!
//! The state is built through the public API (deposit, trade, `force_asset_recovery`); only
//! the field that makes the close zero is then patched into the asset slot.
//!
//! A Kani version of this check was tried and dropped: with symbolic sizes CBMC cannot prune
//! the trade path behind the zero check, and even one concrete case over the full market
//! view did not finish symbolic execution within the 15-minute cap (wide U256 divides).
use percolator::{
    AssetLifecycleV16, AssetStateV16, AssetStateV16Account, EngineAssetSlotV16Account, Market,
    MarketGroupV16HeaderAccount, MarketGroupV16ViewMut, PortfolioAccountV16Account,
    PortfolioV16ViewMut, ProvenanceHeaderV16, ProvenanceHeaderV16Account, SideModeV16,
    TradeRequestV16, V16Config, V16Error,
};

const PRICE: u64 = 1_000_000;
const LONG: usize = 0;
const SHORT: usize = 1;

struct Book {
    header: MarketGroupV16HeaderAccount,
    markets: Vec<Market<u64>>,
    accounts: Vec<PortfolioAccountV16Account>,
}

#[derive(Clone, Copy, Debug)]
enum ZeroCause {
    ExhaustedLongSide,
    ExhaustedShortSide,
    /// the long leg is a prior-reset obligation; `oi_left` keeps the long side's OI positive
    LongObligation {
        oi_left: bool,
    },
    /// the short leg is a prior-reset obligation (the #815 state when `oi_left == false`)
    ShortObligation {
        oi_left: bool,
    },
}

impl Book {
    fn open_pair_in_recovery(q: u128) -> Self {
        let cfg = V16Config::public_user_fund_with_market_slots(1, 1, 0, 10);
        let mut header = MarketGroupV16HeaderAccount::new_dynamic([1; 32], cfg, 1, 0).unwrap();
        let mut markets = vec![Market::new(0, EngineAssetSlotV16Account::default())];
        header
            .activate_empty_asset_slot_not_atomic(0, &mut markets[0].engine, PRICE, 1)
            .unwrap();
        let accounts = (0..2)
            .map(|seed| {
                let provenance = ProvenanceHeaderV16Account::from_runtime(
                    &ProvenanceHeaderV16::new([1; 32], [seed as u8 + 10; 32], [3; 32]),
                );
                let mut account = PortfolioAccountV16Account::default();
                account.init_empty_in_place(provenance).unwrap();
                account
            })
            .collect();
        let mut book = Book {
            header,
            markets,
            accounts,
        };
        for i in [LONG, SHORT] {
            let (header, markets, accounts) =
                (&mut book.header, &mut book.markets, &mut book.accounts);
            let mut m = MarketGroupV16ViewMut::new(header, markets);
            m.deposit_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut accounts[i]),
                1_000_000_000,
            )
            .unwrap();
        }
        {
            let (l, s) = book.accounts.split_at_mut(SHORT);
            let mut m = MarketGroupV16ViewMut::new(&mut book.header, &mut book.markets);
            m.execute_trade_with_fee_loss_stale_scoped_not_atomic(
                &mut PortfolioV16ViewMut::new(&mut l[LONG]),
                &mut PortfolioV16ViewMut::new(&mut s[0]),
                TradeRequestV16 {
                    asset_index: 0,
                    size_q: q as i128,
                    exec_price: PRICE,
                    fee_bps: 0,
                },
                true,
            )
            .unwrap();
            m.force_asset_recovery_not_atomic(0, 1).unwrap();
        }
        assert_eq!(book.asset().lifecycle, AssetLifecycleV16::Recovery);
        book
    }

    fn asset(&self) -> AssetStateV16 {
        self.markets[0].engine.asset.try_to_runtime().unwrap()
    }

    fn patch(&mut self, cause: ZeroCause) {
        let mut a = self.asset();
        match cause {
            ZeroCause::ExhaustedLongSide => a.oi_eff_long_q = 0,
            ZeroCause::ExhaustedShortSide => a.oi_eff_short_q = 0,
            ZeroCause::LongObligation { oi_left } => {
                a.epoch_long += 1;
                a.mode_long = SideModeV16::ResetPending;
                a.pending_obligation_count_long = 1;
                a.raw_basis_sum_long_q = 0;
                if !oi_left {
                    a.oi_eff_long_q = 0;
                }
            }
            ZeroCause::ShortObligation { oi_left } => {
                a.epoch_short += 1;
                a.mode_short = SideModeV16::ResetPending;
                a.pending_obligation_count_short = 1;
                a.raw_basis_sum_short_q = 0;
                if !oi_left {
                    a.oi_eff_short_q = 0;
                }
            }
        }
        self.markets[0].engine.asset = AssetStateV16Account::from_runtime(&a);
    }

    /// The engine call with no rollback around it, so a partial write would be visible.
    fn pair_close(&mut self, long_first: bool, request: u128) -> Result<u128, V16Error> {
        let (l, s) = self.accounts.split_at_mut(SHORT);
        let (mut long, mut short) = (
            PortfolioV16ViewMut::new(&mut l[LONG]),
            PortfolioV16ViewMut::new(&mut s[0]),
        );
        let mut m = MarketGroupV16ViewMut::new(&mut self.header, &mut self.markets);
        if long_first {
            m.force_close_recovery_pair_not_atomic(&mut long, &mut short, 0, request)
        } else {
            m.force_close_recovery_pair_not_atomic(&mut short, &mut long, 0, request)
        }
    }
}

#[test]
fn recovery_pair_zero_close_is_nonprogress_without_mutation() {
    let causes = [
        ZeroCause::ExhaustedLongSide,
        ZeroCause::ExhaustedShortSide,
        ZeroCause::LongObligation { oi_left: false },
        ZeroCause::LongObligation { oi_left: true },
        ZeroCause::ShortObligation { oi_left: false },
        ZeroCause::ShortObligation { oi_left: true },
    ];
    for q in [1u128, 3, 1_000] {
        for cause in causes {
            for long_first in [true, false] {
                for request in [1u128, u128::MAX] {
                    let mut book = Book::open_pair_in_recovery(q);
                    // control: before the patch the same call lands a nonzero close
                    let mut control = Book::open_pair_in_recovery(q);
                    assert_eq!(control.pair_close(long_first, request), Ok(request.min(q)));

                    book.patch(cause);
                    let before = (book.header, book.markets.clone(), book.accounts.clone());
                    let label = format!("q={q} {cause:?} long_first={long_first} req={request}");
                    assert_eq!(
                        book.pair_close(long_first, request),
                        Err(V16Error::NonProgress),
                        "{label}"
                    );
                    assert_eq!(book.header, before.0, "{label}: header written");
                    assert_eq!(book.markets, before.1, "{label}: asset slot written");
                    assert_eq!(book.accounts, before.2, "{label}: account written");
                }
            }
        }
    }
}
