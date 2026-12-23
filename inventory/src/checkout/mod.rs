//! Local checkout experiment. One credit balance and one loyalty record per customer.
#[cfg(feature = "controls")]
mod sqlite;

use crate::{
    model::{Basket, Edit, OFFERS, Offer, Outcome},
    status,
};
use axum::{Json, Router, extract::State, http::StatusCode, routing::post};
use ramdb_ops::{
    Change, Draft, Procedure, ProcedureView, Procedures, Receipt, Record, collections,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

const CUSTOMERS: u32 = 1 << 19;
const CREDIT: u32 = 35_000;

#[derive(Clone, Copy)]
struct Customer(u32);
impl From<Customer> for u32 {
    fn from(id: Customer) -> Self {
        id.0
    }
}

// Keep the existing order, lengths and JSON tags for stored checkouts.
collections! {
    #[derive(Clone, Copy, Serialize, Deserialize)]
    enum Row {
        Item(Offer) => ITEMS[u32; OFFERS],
        Credit(u32) => BALANCES[Customer; CUSTOMERS],
        Points(u32) => LOYALTY[Customer; CUSTOMERS] as counter,
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Checkout {
    customer: u32,
    items: Vec<(u32, Edit)>,
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
struct Paid {
    charged: u32,
    balance: u32,
    earned: u32,
    points: u32,
}
#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(tag = "reason", rename_all = "snake_case")]
enum Declined {
    Requote { index: usize },
    Unavailable { index: usize },
    InsufficientCredit,
}

fn reserve(item: Offer, edit: &Edit, index: usize) -> Result<(Offer, u32), Declined> {
    match item.apply(edit) {
        Change::Keep(Outcome::Requote) => Err(Declined::Requote { index }),
        Change::Keep(Outcome::Unavailable) => Err(Declined::Unavailable { index }),
        Change::Set(next, _) => Ok((next, (item.stock - next.stock) * item.cents)),
        _ => unreachable!("checkout accepts only reservations"),
    }
}

impl Procedure for Checkout {
    type State = Row;
    type Success = Paid;
    type Rejection = Declined;

    fn run(&self, cart: &mut Draft<Row>) -> Result<Paid, Declined> {
        // At most 256 lines, 16 units per offer and 10,106 cents per unit.
        let mut charged = 0;
        for (index, (sku, edit)) in self.items.iter().enumerate() {
            let (next, cost) = reserve(ITEMS.get(cart, *sku), edit, index)?;
            ITEMS.put(cart, *sku, next);
            charged += cost;
        }
        let customer = Customer(self.customer);
        let balance = BALANCES
            .get(cart, customer)
            .checked_sub(charged)
            .ok_or(Declined::InsufficientCredit)?;
        BALANCES.put(cart, customer, balance);

        let earned = charged / 100;
        let points = LOYALTY
            .add(cart, customer, earned)
            .expect("a customer can earn at most 350 points on the initial credit");
        Ok(Paid {
            charged,
            balance,
            earned,
            points,
        })
    }
}

enum Reads {
    Local(ProcedureView<Checkout>),
    #[cfg(feature = "controls")]
    Sql(std::path::PathBuf),
}
struct Shop {
    orders: Procedures<Checkout>,
    reads: Reads,
}

pub(super) fn router(mode: &str, root: &Path) -> Router {
    let shop = match mode {
        "checkout" => {
            let offers = (0..OFFERS).map(|i| ITEMS.seed(i, Offer::initial(i)));
            let accounts = (0..CUSTOMERS).flat_map(|i| {
                [
                    BALANCES.seed(Customer(i), CREDIT),
                    LOYALTY.seed(Customer(i), 0),
                ]
            });
            let (orders, reads) =
                Procedures::open_seeded(root.join("checkout"), offers.chain(accounts)).unwrap();
            Shop {
                orders,
                reads: Reads::Local(reads),
            }
        }
        #[cfg(feature = "controls")]
        "checkout-sqlite" => sqlite::open(root),
        _ => panic!("enable controls for checkout-sqlite"),
    };
    Router::new()
        .route("/api/checkout", post(checkout))
        .route("/api/statement", post(statement))
        .with_state(Arc::new(shop))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Order {
    id: String,
    customer: u32,
    items: Vec<serde_json::Map<String, Value>>,
}
impl Order {
    fn validate(self) -> Option<(String, Checkout)> {
        let Self {
            id,
            customer,
            items,
        } = self;
        if customer >= CUSTOMERS || !(1..=256).contains(&items.len()) {
            return None;
        }
        let (id, items) = Basket { id, items }.edits()?;
        Some((id, Checkout { customer, items }))
    }
}
async fn checkout(
    State(shop): State<Arc<Shop>>,
    Json(body): Json<serde_json::Map<String, Value>>,
) -> Result<Json<Value>, StatusCode> {
    let (id, request) = serde_json::from_value::<Order>(body.into())
        .ok()
        .and_then(Order::validate)
        .ok_or(StatusCode::BAD_REQUEST)?;
    let receipt = shop.orders.submit(id, request).await.map_err(status)?;
    Ok(Json(match receipt {
        Receipt::Reply(Ok(paid)) => json!({"status":"paid","receipt":paid}),
        Receipt::Reply(Err(decline)) => json!({"status":"declined","error":decline}),
        Receipt::Conflict => json!({"status":"conflict"}),
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    customer: u32,
    skus: Vec<u32>,
}
#[derive(Serialize)]
struct Statement {
    balance: u32,
    points: u32,
    items: Vec<Offer>,
}
async fn statement(
    State(shop): State<Arc<Shop>>,
    Json(q): Json<Query>,
) -> Result<Json<Statement>, StatusCode> {
    if q.customer >= CUSTOMERS || q.skus.len() > 256 || q.skus.iter().any(|&sku| sku >= OFFERS) {
        return Err(StatusCode::BAD_REQUEST);
    }
    Ok(Json(match &shop.reads {
        Reads::Local(reads) => {
            let view = reads.snapshot().map_err(status)?;
            let customer = Customer(q.customer);
            Statement {
                balance: BALANCES.get(&view, customer),
                points: LOYALTY.get(&view, customer),
                items: q
                    .skus
                    .into_iter()
                    .map(|sku| ITEMS.get(&view, sku))
                    .collect(),
            }
        }
        #[cfg(feature = "controls")]
        Reads::Sql(file) => sqlite::statement(file, q),
    }))
}

#[test]
fn largest_checkout_receipt_fits() {
    use std::num::NonZeroU32;
    let request = Checkout {
        customer: CUSTOMERS - 1,
        items: (0..256)
            .map(|_| {
                (
                    OFFERS - 1,
                    Edit::Reserve {
                        units: NonZeroU32::new(crate::model::MAX_STOCK).unwrap(),
                        cents: NonZeroU32::MAX,
                    },
                )
            })
            .collect(),
    };
    let result: Result<Paid, Declined> = Ok(Paid {
        charged: CREDIT,
        balance: CREDIT,
        earned: 350,
        points: 350,
    });
    assert!(serde_json::to_vec(&(request, result)).unwrap().len() + 4 + 64 + 24 <= 65536);
}

#[test]
fn existing_checkout_layout() {
    let customer = Customer(7);
    let (sku, item) = ITEMS.seed(1, Offer::initial(1));
    let (credit, balance) = BALANCES.seed(customer, 100);
    let (points, loyalty) = LOYALTY.seed(customer, 9);
    assert_eq!((sku, credit, points), (1, 2_097_159, 2_621_447));
    assert_eq!(
        json!(item),
        json!({"Item":{"sku":1,"cents":8343,"stock":16}})
    );
    assert_eq!(json!(balance), json!({"Credit":100}));
    assert_eq!(json!(loyalty), json!({"Points":9}));
    assert_eq!(LOYALTY.seed(Customer(CUSTOMERS - 1), 0).0, 3_145_727);
}
