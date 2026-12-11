# ماژول عملیاتی کاغذی (Paper Ops) — طراحی و نقشهٔ اجرا

**نوع سند:** طراحی فنی و پیشنهاد اجرایی
**تاریخ:** ۱۰ دسامبر ۲۰۲۶
**مبنا:** بررسی کد `mev-scout` و الگوهای معماری `degenbot` (نسخهٔ `0.6.0-alpha.21`)
**سند مرتبط:** [`DEGENBOT_LEARNINGS_FOR_MEV_SCOUT.md`](./DEGENBOT_LEARNINGS_FOR_MEV_SCOUT.md)
**وضعیت:** **P0 تا P3 پیاده‌سازی شد.** ledger افزایشی، reconciler مشترک، bid/inclusion، واژگان `Decision`, bucketهای شکست، `SizingEvidence`, `CapitalPosture` و اعتبارسنجی boot فعال‌اند؛ پیش‌فرض‌های قدیمی (بدون کلید جدید) دست‌نخورده مانده‌اند. موارد «باز» در انتهای هر بلوک وضعیت فهرست شده‌اند.

---

## ۱. هدف

هدف، ساخت یک **ماژول عملیاتی با پول مجازی** است که رفتارش از بیرون با یک ربات واقعی قابل اشتباه باشد:

- در حلقهٔ زنده روی head جدید بیدار شود، نه روی یک batch بسته.
- برای هر فرصت یک تصمیم نامدار بگیرد (`Bid` / `Observe` / `Drop`) و دلیل آن را ثبت کند.
- ترتیب ساخت → شبیه‌سازی → پذیرش → تسویه را مثل یک ارسال واقعی طی کند.
- reorg و head تکراری را درست مدیریت کند.
- کیف پول مجازی، drawdown و flash-loan را دقیق نگه دارد.
- در پایان، خروجی آن با مسیر واقعی (revm/anvil) قابل مقایسه باشد.

نکتهٔ مهم: **degenbot خودش paper-trading با سرمایهٔ مجازی ندارد.** نزدیک‌ترین چیز به آن `ObserveReason::ObserveOnly` در `degenbot-strategy/src/backrun.rs` است که فقط journal می‌کند و هرگز bid نمی‌زند. بنابراین آنچه از degenbot قرض می‌گیریم **ساختار چرخهٔ عمر و انضباط state** است، نه رفتار معاملاتی. در مقابل، `mev-scout` از نظر حسابداری کاغذی جلوتر است و باید همان را حفظ و تقویت کند.

---

## ۲. وضعیت فعلی (آنچه داریم)

| قابلیت | محل فعلی | وضعیت |
|---|---|---|
| دفتر خالص و deterministic | `core/src/paper/ledger.rs` — `LedgerPolicy::apply` | موجود |
| شبیه‌سازی state-exact با overlay | `paper/ledger.rs` — `apply_simulated`، `paper/sim.rs` | موجود |
| اجرای مجازی revm/anvil | `paper/ledger.rs` — `apply_executed`، `exec/session.rs` | موجود |
| کیف پول، reserve، drawdown | `LedgerPolicy { starting_gas_wei, reserve_wei, max_fills_per_block }` | موجود |
| flash-loan fee و repay check | `paper/sim.rs` — `SimPolicy { flash_loan, fee_bps }` | موجود |
| reconciliation کاغذی↔اجرا | `paper/recon.rs` — `paper_vs_executed` | موجود |
| persistence | `paper/store.rs` — `paper_sessions` / `paper_fills` | موجود |
| optimizer اندازه | `paper/optimizer.rs` — `AmountSweep` | موجود |
| head transition و reorg | `jobs/live.rs` — `HeadTransition`؛ `pool/discovery/reorg.rs` | موجود |
| پیکربندی | `config/settings.rs` — `PaperConfig` (`[paper]`) | موجود |

### شکاف‌ها

| شکاف | توضیح | الگوی degenbot |
|---|---|---|
| G1 | `PaperMode` فقط نوع job را می‌گوید؛ هیچ state صریحی برای چرخهٔ عمر نشست نیست. | ADR-095 explicit lifecycle state |
| G2 | `PaperFill` فقط نتیجهٔ نهایی است؛ مسیر Planned→Simulated→Accepted→Settled ثبت نمی‌شود. | `submission_ledger.rs` (`Signed→Broadcast→Landed/Stale/Orphaned`) |
| G3 | `FillSkipReason` صرفاً یک enum دلیل است؛ تفکیک `Bid/Observe/Drop` و `KillSwitch/BudgetExhausted` ندارد. | `backrun.rs` (`Decision`, `ObserveReason`) |
| G4 | هر خطا یک skip است؛ هیچ bucket/action ندارد. `MAX_CONSECUTIVE_FAILURES=5` یک نسخهٔ خام است. | `docs/failure-policy.md`، ADR-040 |
| G5 | reconciler مستقل per-head وجود ندارد؛ منطق reorg داخل حلقهٔ `live` پخش است. ✅ `PaperReconciler` + `chain/head.rs` | `head_reconciliation.rs` |
| G6 | `wallet / borrowed / flash` ضمنی است و یک tri-state نامدار ندارد. | `sim/capital.rs` (`ProbeCapital`) |
| G7 | هیچ رده‌بندی برای اعتبار اندازهٔ بهینه (`Heuristic` vs `Bounded`) نداریم. | `solve/gate.rs`، ADR-108 |
| G8 | `ExecContext` در هر فراخوانی پارامترها را بازسازی می‌کند. | `execution_context.rs` |

---

## ۳. طراحی

### ۳.۱ چرخهٔ عمر نشست

`PaperSession` فعلی یک رکورد DB است. یک نوع جدا برای state در حافظه اضافه می‌کنیم و رکورد DB را از آن مشتق می‌کنیم.

```rust
// core/src/paper/ops.rs (جدید)

/// وضعیت چرخهٔ عمر یک نشست عملیاتی کاغذی. تنها نویسندهٔ این state،
/// `PaperOpsSession` است؛ هیچ‌جای دیگری آن را دستکاری نمی‌کند.
pub enum OpsPhase {
    /// منابع و هویت استقرار در حال ساخت است؛ هیچ تصمیمی گرفته نمی‌شود.
    Boot,
    /// head اول و pool state در حال هم‌ترازی است؛ فقط Observe.
    Warmup,
    /// حلقهٔ اصلی؛ Bid/Observe/Drop مجاز است.
    Live,
    /// stop درخواست شده؛ سفارش‌های باز باید تعیین تکلیف شوند.
    Draining,
    /// همهٔ سفارش‌ها terminal شده‌اند.
    Stopped,
    /// bucket با action=Exit فعال شده است.
    Failed { bucket: FailureBucket },
}
```

```mermaid
stateDiagram-v2
    [*] --> Boot
    Boot --> Warmup: deployment ready
    Boot --> Failed: config/budget invalid
    Warmup --> Live: first head reconciled
    Warmup --> Failed: pool state desync
    Live --> Draining: stop requested
    Live --> Failed: bucket action = Exit
    Draining --> Stopped: open orders terminal
    Draining --> Failed: drain timeout
    Stopped --> [*]
    Failed --> [*]
```

**قاعده:** `Boot`/`Warmup` هرگز `Bid` نمی‌دهند. این جلوی همان کلاس باگی را می‌گیرد که در degenbot منجر به تصمیم روی state ناقص شد.

### ۳.۲ دفتر سفارش کاغذی

```rust
/// یک سفارش کاغذی از لحظهٔ برنامه‌ریزی تا سرنوشت نهایی.
pub struct PaperOrder {
    pub order_id: String,
    pub session_id: String,
    pub block_number: u64,
    /// هش بلوکی که تصمیم روی آن گرفته شد؛ برای تطبیق reorg.
    pub parent_hash: B256,
    pub canonical_id: Option<String>,
    pub strategy: String,
    pub state: PaperOrderState,
    pub planned_net_wei: i128,
    pub borrowed_wei: u128,
    pub sizing: SizingEvidence,
    pub updated_at: u64,
}

pub enum PaperOrderState {
    Planned,
    Simulated { net_wei: i128, gas_used: u64 },
    Accepted { wallet_before: u128, wallet_after: u128 },
    Settled { block: u64, net_wei: i128 },
    /// head عوض شد و این سفارش روی شاخهٔ orphan بود.
    Stale { at_block: u64 },
    /// والد سفارش حذف شد؛ سود آن باید برگشت بخورد.
    Orphaned { ancestor: u64 },
    Dropped(RejectReason),
}
```

نگاشت به degenbot: همان ایدهٔ `submission_ledger.rs` که **حقیقت ارسال** را از **حقیقت wire** جدا نگه می‌دارد. در حالت کاغذی، «wire» وجود ندارد، اما FSM و جداول یکی می‌مانند تا وقتی `exec = revm/anvil` شد، همان مسیر بدون بازنویسی کار کند.

> **قاعدهٔ عدم‌merge:** `PaperOrderState` حقیقت سفارش است؛ `paper_fills` حقیقت حسابداری. این دو per-head تطبیق می‌شوند (بخش ۳.۴) و هرگز در یک ردیف ادغام نمی‌شوند.

### ۳.۳ واژگان تصمیم

```rust
/// خروجی هر فریم. مجموعهٔ بسته؛ همین enum منبع برچسب متریک است.
pub enum Decision {
    Bid { order_id: String, bid_wei: u128, max_priority_fee_wei: u128 },
    Observe { reason: RejectReason },
    Drop { reason: RejectReason },
}
```

**اصلاح مهم:** `RejectReason` از قبل در `core/src/explorer/reject.rs` وجود دارد (۳۰+ نوع، شامل `QuoteExpired`، `QuoteDrift`، `RepayFailed`، `NonceConflict`، `SimFailed`، `RiskFlagBlocked`). نباید یک enum موازی بسازیم؛ همان را منبع واحد می‌کنیم و فقط دلایل مخصوص چرخهٔ عملیاتی را به آن اضافه می‌کنیم:

```rust
// افزودن به enum موجود در explorer/reject.rs
KillSwitch,
BudgetExhausted,
ObserveOnly,
AlreadySettled,
GapPending,
ReorgTooDeep,
```

`FillSkipReason` در `paper/types.rs` برای سازگاری با ردیف‌های DB می‌ماند، اما `Decision` باید همیشه `RejectReason` را حمل کند؛ یک `impl From<FillSkipReason> for RejectReason` نگاشت را نگه می‌دارد.

قواعد مهم (از `backrun.rs`):

- `RejectReason::ALL` وجود داشته باشد و **تنها** تبدیل به رشته `as_str` باشد؛ هیچ دادهٔ زنجیره‌ای داخل برچسب نرود.
- یک تابع `honest()` داشته باشیم تا برچسب دروغین نشود؛ مثلاً اگر کاندیدی به‌خاطر نبود pool حذف شد، `NoCandidate` ثبت نشود بلکه `SimPathUnavailable` ثبت شود.
- `Bid` فقط وقتی صادر شود که **همهٔ** گیت‌ها پاس شده باشند؛ نه اینکه بعداً ledger آن را رد کند.

### ۳.۴ تطبیق per-head

```rust
pub struct PaperReconciler {
    last_head: Option<HeadObservation>,
    /// عمق مجاز rewind؛ با `REORG_MAX_ROLLBACK_DEPTH` (۶۴) هم‌تراز است.
    safety_depth: u64,
}

// از `HeadTransition` مشترک استفاده می‌کند (بدون enum موازی):
// First | Unchanged | Advanced | Reorg { rewind_to } | Unknown
```

الگوریتم:

1. head جدید را با `last_head` مقایسه کن (همان منطق `canonical_head_transition` فعلی در `jobs/live.rs`).
2. اگر تکراری بود → `Unchanged` (idempotent؛ هیچ تصمیمی دوباره گرفته نمی‌شود).
3. اگر `Rewind` بود:
   - سفارش‌های `Settled` با `block > to` → `Stale`.
   - سفارش‌های `Planned/Simulated/Accepted` با `parent_hash` غیرکانونیکال → `Orphaned`.
   - سود آن‌ها از wallet برگشت بخورد.
4. اگر عمق reorg از `safety_depth` بیشتر بود → `is_too_deep()` مقدار true می‌دهد (bucket `ReorgTooDeep` در P2)؛ ledger با `RollbackReport.too_deep` همان را تأیید می‌کند و سازگاری را حفظ می‌کند.

**بازآرایی پیشنهادی:** `HeadObservation` و `HeadTransition` الان private در `jobs/live.rs` هستند. آن‌ها را به یک ماژول مشترک (مثلاً `core/src/chain/head.rs`) منتقل کنیم تا `jobs/live.rs` و `paper/ops.rs` هر دو مصرف‌کنندهٔ یک نوع باشند. این همان درس «یک لایه، یک مصرف‌کننده» در ADR-093 است.

### ۳.۵ bucketهای شکست

```rust
pub enum FailureAction { Observe, Event, Quarantine, Exit }

pub enum FailureBucket {
    RpcGap,
    PoolStateDesync,
    SimReplayFailed,
    ExecBuildFailed,
    LedgerInvariant,
    BudgetExhausted,
    ReorgTooDeep,
}

pub enum FailureSurface {
    Session,
    Strategy(Strategy),
    Pool(Address),
    Global,
}
```

پیکربندی:

```toml
[failure_policy]
rpc_gap = "observe"
pool_state_desync = "quarantine"
sim_replay_failed = "event"
ledger_invariant = "exit"
reorg_too_deep = "exit"
```

**تفاوت با وضع فعلی:** `FillSkipReason` دلیل یک fill است؛ `FailureBucket` سیاست یک رخداد. یک `SimPathUnavailable` تکراری نباید بی‌صدا ۱۰۰ بار skip شود؛ باید یا `event` بدهد یا کل pool را `quarantine` کند. `MAX_CONSECUTIVE_FAILURES = 5` فعلی حذف و با bucket جایگزین می‌شود.

### ۳.۶ وضعیت سرمایهٔ صریح

```rust
pub enum CapitalPosture {
    /// پول واقعی؛ در paper غیرفعال است.
    Production,
    /// کیف پول مجازی با موجودی اولیه (نگاشت به `starting_gas_wei`).
    SelfFund { wallet_wei: u128 },
    /// فقط flash-loan؛ هیچ سرمایهٔ اولیه‌ای وجود ندارد.
    ZeroBalance,
}
```

نگاشت:

| Posture | `starting_gas_wei` | `borrowed_wei` | `flash_loan` |
|---|---|---|---|
| `SelfFund` | مقدار wallet | ۰ یا مبلغ مسیر | اختیاری |
| `ZeroBalance` | ۰ | کل ورودی مسیر | اجباری |

این tri-state از سردرگمی فعلی «wallet در برابر borrowed» در `PaperFill` جلوگیری می‌کند و مستقیماً با `FlashLoanProvider` جور است.

### ۳.۷ شواهد اندازه (Sizing Evidence)

```rust
pub enum SizingEvidence {
    /// اندازهٔ پیشنهادی detector، بدون جست‌وجوی بیشتر.
    DetectorQuote,
    /// جست‌وجوی grid محدودشده؛ `steps` تعداد نقاط است.
    GridBounded { steps: u16 },
    /// جواب بسته و اثبات‌شده (در آینده).
    ClosedForm,
}
```

روی `PaperFill` و `PaperOrder` ذخیره شود. گزارش نباید بگوید «بهینه»؛ باید بگوید «بهترین در grid با N نقطه» یا «quote خام detector». این همان درس ADR-108 است: ادعای optimality فقط جایی که قابل اثبات است.

### ۳.۸ هویت استقرار

```rust
/// یک‌بار در Boot ساخته می‌شود و در کل نشست immutable است.
pub struct DeploymentIdentity {
    pub chain_id: u64,
    pub executor: Address,
    pub vault: Address,
    pub weth: Address,
    pub provider: FlashLoanProvider,
    pub routers: VenueRouters,
}
```

`ExecContext` فعلی این اطلاعات را دارد ولی `plan_for` در هر فراخوانی بخشی را بازسازی می‌کند. `DeploymentIdentity` را در Boot بسازیم و `ExecContext` فقط backend handleها (revm/anvil) را نگه دارد.

### ۳.۹ هم‌ترازی با هدف: «ربات واقعی، پول مجازی»

**اصل راهنما:** `live` نباید به دو مسیر جدا تبدیل شود. یک حلقهٔ `live` می‌ماند و تنها مؤلفه‌ای که عوض می‌شود backend تسویه است: `paper` (پیش‌فرض)، `revm`، `anvil`، و بعداً `real`. `PaperOrder` همان interface مشترک است. `PaperMode` (نوع job) و `OpsPhase` (چرخهٔ عمر runtime) دو محور جدا هستند و نباید ادغام شوند.

| مرحلهٔ ربات واقعی | وضعیت فعلی `live` | لازمهٔ این طراحی |
|---|---|---|
| head / pending feed | polling tip + `capture_pending` + `pending_backrun` | حفظ + اندازه‌گیری latency |
| detect | ✅ `pipeline::run_range_hybrid` | حفظ |
| quote / risk gate | ✅ `apply_gate` (`QuoteExpired`/`QuoteDrift`/`RiskFlagBlocked`) | حفظ |
| size | ✅ `optimizer` | ثبت `SizingEvidence` |
| decide bid | ✅ `BidPolicy` + `bid_wei` مشتق از سود (پیش‌فرض off) | حفظ + `winning_bid_premium` به‌عنوان تخمین قدیمی |
| simulate | ✅ revm/anvil یا overlay | حفظ |
| submit | ⚠️ ledger مستقیم book می‌کند | `PaperOrderState::Accepted` |
| inclusion | ✅ `InclusionOutcome` (Won/Outbid/NotIncluded) | حفظ + `PaperOrder` FSM |
| monitor / reconcile | ⚠️ فقط head/reorg برای discovery | `PaperReconciler` + rollback ledger |
| P&L | ⚠️ محاسبهٔ batch مجدد | ledger افزایشی |

#### دو شکاف رفتاری اصلی

1. **ledger افزایشی نیست.** `update_ledger` در `jobs/live.rs` هر pass کل `session_opps` را از `starting_gas_wei` دوباره محاسبه می‌کند (کامنت خودش هم می‌گوید «recomputes the wallet from `starting_gas_wei` every time»). این یک backtest با feed زنده است، نه ربات. یک ربات state را حمل می‌کند و هر سفارش را **یک‌بار** apply می‌کند. باید `PaperWallet` و `PaperLedgerState` بسازیم:
   ```rust
   pub struct PaperWallet { pub balance_wei: u128, pub peak_wei: u128, pub drawdown_wei: u128 }
   impl PaperWallet { pub fn apply(&mut self, order: &PaperOrder) -> WalletDelta; }
   ```
   `apply` باید idempotent باشد (بر اساس `order_id`) تا reorg و replay دوباره‌شماری نکنند.

2. **مرحلهٔ bid / inclusion غایب است.** ربات واقعی قیمت پیشنهاد می‌دهد، ارسال می‌کند و ممکن است ببازد. الان `winning_bid_premium` فقط هزینه را بالا می‌برد و `same_block_competition_loss_rate` در `paper/types.rs` در واقع نسبت «هزینه/گس» است، نه نرخ باخت. برای P&L صادقانه:
   ```rust
   pub enum InclusionOutcome {
       Won { block: u64, tx_index: Option<usize> },
       Lost { reason: LossReason },
       NotIncluded,
       Outbid { winning_bid_wei: u128 },
   }
   pub enum LossReason { SimRevert, NonceConflict, StateMoved, Frontrun, BackrunTaken }
   ```
   - `bid_wei` باید از سود انتظاری و حاشیهٔ رقابت مشتق شود، نه یک درصد ثابت.
   - یک مدل رقابت قابل تنظیم لازم است (احتمالی، آستانه‌ای، یا adversarial) تا حالت پیش‌فرض «همه را می‌بریم» نباشد.

#### اثر جانبی مهم: reorg روی ledger

الان `note_reorg` فقط discovery را rewind می‌کند و `session_opps` دست‌نخورده می‌ماند. چون ledger دوباره از صفر محاسبه می‌شود، فرصت‌های شاخهٔ orphan می‌توانند دوباره book شوند و بلوک‌های جایگزین هم دوباره append شوند. `PaperReconciler` باید علاوه بر discovery، سفارش‌های ledger را هم `Stale` / `Orphaned` کند و سود آن‌ها را برگشت بزند.

#### جمع‌بندی هم‌ترازی

جهت طراحی درست است، اما **کافی نیست**. سه چیز باید به نقشه اضافه شود تا ادعای «دقیقاً مثل یک ربات» درست باشد:

1. ledger افزایشی و idempotent (`PaperWallet` + apply-per-order) ✅،
2. `InclusionOutcome` و bid مشتق از سود + مدل رقابت ✅ (پیش‌فرض off برای حفظ رفتار)،
3. rollback سفارش‌های ledger در reorg ✅.

بدون این سه، ما یک **شبیه‌ساز سود خوش‌بینانه** داریم، نه یک ربات کاغذی واقعی‌نما.

---

## ۴. مدل داده

جدول جدید در `paper/store.rs` (کنار `paper_sessions` / `paper_fills`):

```sql
CREATE TABLE IF NOT EXISTS paper_orders(
  order_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  block_number INTEGER NOT NULL,
  parent_hash TEXT NOT NULL,
  canonical_id TEXT,
  strategy TEXT NOT NULL,
  state TEXT NOT NULL,              -- planned|simulated|accepted|settled|stale|orphaned|dropped
  state_json TEXT NOT NULL,         -- payload کامل enum (net_wei، wallet_after، ancestor، …)
  reject_reason TEXT,               -- فقط برای dropped (denormalized از state_json)
  planned_net_wei TEXT NOT NULL,
  borrowed_wei TEXT NOT NULL,
  sizing TEXT NOT NULL,             -- detector_quote|grid_bounded:N|closed_form
  updated_at INTEGER NOT NULL,
  FOREIGN KEY(session_id) REFERENCES paper_sessions(session_id)
);
CREATE INDEX IF NOT EXISTS paper_orders_session
  ON paper_orders(session_id, block_number);
CREATE INDEX IF NOT EXISTS paper_orders_state
  ON paper_orders(session_id, state);
CREATE INDEX IF NOT EXISTS paper_orders_open
  ON paper_orders(session_id) WHERE state IN ('planned','simulated','accepted');
```

نکته: `FOREIGN KEY` بدون `PRAGMA foreign_keys = ON` اعمال نمی‌شود. `configure_connection` اکنون صریحاً `PRAGMA foreign_keys = OFF` می‌گذارد تا نیّت قبلی مستند شود: ردیف‌های order ممکن است قبل از ردیف session نوشته شوند.

ستون‌های جدید روی جدول‌های موجود:

```sql
ALTER TABLE paper_sessions ADD COLUMN phase TEXT;            -- OpsPhase نهایی
ALTER TABLE paper_sessions ADD COLUMN capital TEXT;          -- production|self_fund|zero_balance
ALTER TABLE paper_sessions ADD COLUMN sizing_summary TEXT;   -- شمارش هر رده
ALTER TABLE paper_fills ADD COLUMN sizing TEXT;              -- SizingEvidence
ALTER TABLE paper_fills ADD COLUMN order_id TEXT;            -- اتصال به paper_orders
ALTER TABLE paper_fills ADD COLUMN bid_wei TEXT NOT NULL DEFAULT '0'; -- builder tip
```

---

## ۵. پیکربندی

افزودن به `PaperConfig`:

```toml
[paper]
# رفتار عملیاتی
ops = true                    # فعال‌سازی حلقهٔ per-head به‌جای batch
capital = "self_fund"         # production | self_fund | zero_balance
kill_switch_file = ""         # اگر وجود داشته باشد، فقط Observe
reorg_safety_depth = 8
# مدل مزایدهٔ همان بلوک (bid مشتق از سود)
competition = "off"           # off | probabilistic | always_win
bid_share = 0.0               # کسر سود ناخالص که به builder پیشنهاد می‌شود (0.0..=1.0)
bid_min_profit_wei = "0"      # حداقل سود خالصِ باقی‌مانده بعد از پرداخت bid
bid_seed = 0                  # seed قطعیِ draw مدل احتمالی
# سیاست شکست (اختیاری؛ پیش‌فرض‌ها در کد)
[paper.failure_policy]
rpc_gap = "observe"
pool_state_desync = "quarantine"
```

قواعد:

- `capital = "production"` در paper باید خطای boot بدهد (نه اینکه بی‌صدا مثل SelfFund رفتار کند).
- `ops = true` و `exec = "none"` مجاز است (کاغذی خالص)؛ `ops = true` و `exec = "revm/anvil"` یعنی کاغذی + تأیید اجرا.
- `reorg_safety_depth` باید با عمق journal فعلی pool state هم‌تراز باشد؛ اگر بزرگ‌تر تنظیم شد، boot هشدار/خطا بدهد.

---

## ۶. نقشهٔ اجرایی

| فاز | کار | فایل‌ها | معیار پذیرش |
|---|---|---|---|
| **P0** | **`DeploymentIdentity` و ساخت یک‌بار در Boot** ✅ | `exec/session.rs`, `exec/plan.rs`, `jobs/live.rs` | هیچ بازسازی پارامتری در `plan_for` نماند؛ تست boot |
| **P0** | **`PaperOrder` + `PaperOrderState` + جدول `paper_orders`** ✅ | `paper/types.rs`, `paper/store.rs`, `paper/ops.rs` | insert/read/update round-trip؛ state machine تست شود |
| **P0** | **ledger افزایشی `PaperWallet` + apply-per-order (idempotent)** ✅ | `paper/ledger.rs`, `jobs/live.rs` | pass دوم سود را دوباره اضافه نکند؛ `order_id` تکراری نادیده گرفته شود |
| **P1** | **`Decision` با `RejectReason` موجود و اتصال به متریک** ✅ | `paper/types.rs`, `paper/ledger.rs`, `explorer/reject.rs` | `RejectReason::ALL` پوشش تست؛ `as_str` یکتا؛ بدون enum موازی |
| **P1** | **`PaperReconciler` + انتقال `HeadObservation` به ماژول مشترک** ✅ | `chain/head.rs` (جدید), `jobs/live.rs`, `paper/ops.rs` | head تکراری idempotent؛ reorg ۸ بلوکی درست؛ `session_opps` هم rollback شود |
| **P1** | **`InclusionOutcome` + bid مشتق از سود + مدل رقابت** ✅ | `paper/inclusion.rs`, `paper/ledger.rs`, `config/settings.rs` | باخت/outbid قابل ثبت؛ P&L با نرخ باخت صفر و ۱۰۰٪ تست شود |
| **P2** | **`FailureBucket` / `FailureAction` و حذف `MAX_CONSECUTIVE_FAILURES`** ✅ | `jobs/live.rs`, `paper/types.rs`, `config/settings.rs` | هر bucket حداقل یک تست رفتار |
| **P2** | **`SizingEvidence` روی fill و گزارش** ✅ | `paper/optimizer.rs`, `paper/types.rs`, `paper/ledger.rs`, `jobs/live.rs` | گزارش بدون کلمهٔ «optimal» |
| **P3** | **`CapitalPosture` tri-state و جداسازی wallet/borrowed** ✅ | `paper/sim.rs`, `paper/ledger.rs`, `config/settings.rs` | `ZeroBalance` با flash اجباری تست شود |
| **P3** | **اعتبارسنجی boot-time برای سرمایه/عمق/budget** ✅ | `config/settings.rs`, `jobs/live.rs` | تنظیم نامعتبر در boot خطا بدهد |

> **وضعیت P0 (ledger افزایشی) — پیاده‌سازی‌شده:**
>
> - `PaperWallet` و `PaperLedgerState` در `paper/ledger.rs`: کیف پول، peak/drawdown و گیت‌های هر بلوک (`used_pools`, `fills`) بین passها حمل می‌شوند.
> - هر سفارش با `order_id` (canonical_id + block + tx) یک‌بار apply می‌شود؛ ingest تکراری no-op است.
> - `jobs/live.rs::update_ledger` برای مسیرهای assumed و state-sim حالا افزایشی است؛ `session_opps` فقط برای backend اجرای revm/anvil باقی ماند.
> - تست‌ها: `incremental_second_ingest_does_not_double_book`، `incremental_matches_batch_across_passes`، `incremental_simulated_matches_batch_and_is_idempotent`.
> - **rollback در reorg (پیاده‌سازی‌شده):** `PaperLedgerState::rollback_after(head, rewind_to)` سفارش‌های بلوک‌های orphan را از `fills`/`skips`/`blocks`/`seen` حذف و wallet/totals را از fillهای باقی‌مانده بازسازی می‌کند. `jobs/live.rs::note_reorg` آن را صدا می‌زند و `session_opps`/`session_seeds` را هم prune می‌کند. عمق > 64 با `too_deep` علامت می‌خورد ولی ledger همچنان سازگار می‌شود. تست‌ها: `rollback_removes_orphan_fills_and_rebuilds_wallet`، `rollback_allows_reingest_of_orphan_order_on_replacement_block`، `rollback_deep_reorg_still_removes_orphan_but_flags_too_deep`.

> **وضعیت P1 (bid/inclusion) — پیاده‌سازی‌شده:**
>
> - `paper/inclusion.rs`: `InclusionOutcome` (`Won { bid_wei }` / `Outbid { our_bid, winning_bid }` / `NotIncluded`)، `CompetitionModel` (`off` / `probabilistic` / `always_win`) و `BidPolicy`.
> - bid از سود مشتق می‌شود: `bid = gross * bid_share`، سقف‌خورده تا `net - bid >= min_profit_wei`. مدل احتمالی از drawdeteministic بر اساس `seed` + `order_id` استفاده می‌کند (بدون RNG خارجی، قابل بازتولید).
> - ledger افزایشی هنگام برد، `bid` را به cost basis اضافه می‌کند: `gas_wei = gas + bid` و `net_wei = gross - gas - bid`. هنگام `Outbid` هیچ سودی book نمی‌شود و skip با `FillSkipReason::Outbid` ثبت می‌شود؛ `NotIncluded` با `BidUnprofitable`.
> - **پیش‌فرض `competition = "off"`** رفتار قبلی (همه برنده، bid صفر) را بیت‌به‌بیت حفظ می‌کند؛ تمام تست‌های موجود بدون تغییر سبز ماندند.
> - پیکربندی: `[paper] competition`, `bid_share`, `bid_min_profit_wei`, `bid_seed`.
> - گزارش: خط `auction:` وقتی مدل فعال است (`won / outbid / unprofitable / bid paid`).
> - **محدودیت باز:** مسیر batch (`apply`/`apply_simulated`) و مسیر exec (`execute_ledger`) عمداً روی `off` می‌مانند؛ bid فقط روی ledger افزایشی live اعمال می‌شود تا exec گس واقعی را دوباره‌شماری نکند. `FailureBucket` هنوز P2 باز است.

> **وضعیت P1 (reconciler per-head) — پیاده‌سازی‌شده:**
>
> - `chain/head.rs` (جدید): `HeadObservation`، `HeadTransition` و `canonical_head_transition` از `jobs/live.rs` منتقل شدند تا `live` و لایهٔ paper از یک تعریف مشترک استفاده کنند.
> - `paper/ops.rs` (جدید): `PaperReconciler` مالک آخرین head پذیرفته‌شده است. `observe()` تکراری را `Unchanged` برمی‌گرداند (idempotent) و فقط `Reorg` را می‌شمارد؛ `is_too_deep()` با `REORG_MAX_ROLLBACK_DEPTH` (۶۴) هم‌تراز است.
> - `LiveContext.reconciler` جای متغیر محلی `canonical_head` در `run_loop` را گرفت؛ مسیر rollback همان `note_reorg` است که ledger + `session_opps` + `session_seeds` را با هم prune می‌کند.
> - تست‌ها: `duplicate_head_is_idempotent_and_does_not_count_a_reorg`، `eight_block_reorg_rewinds_to_the_trusted_block`، `depth_is_measured_from_head_to_trusted_block`، `reset_makes_the_next_head_a_first_observation` (به‌همراه تست‌های منتقل‌شده در `chain::head`).
> - پیش‌فرض‌ها بدون تغییر: `safety_depth` همان ۶۴ است و هیچ کلید TOML جدیدی لازم نشد.

> **وضعیت P1 (واژگان Decision) — پیاده‌سازی‌شده:**
>
> - `Decision` (`Bid`/`Observe`/`Drop`) در `paper/types.rs` از `RejectReason` موجود استفاده می‌کند؛ enum موازی ساخته نشد.
> - `Decision::from_reject` تنها نقطهٔ نگاشت است: دلایل گذرا (`QuoteDrift`, `SimFailed`, `GapPending`, …) → `Observe`؛ دلایل سخت → `Drop`. `FillSkipReason::reject_reason()` نگاشت DB را نگه می‌دارد.
> - تولیدکننده‌ها: `PaperFill::decision()` همیشه `Bid` است (فقط بعد از عبور همهٔ گیت‌ها و بردن auction ساخته می‌شود)؛ `PaperSkip::decision()` از نگاشت مشترک می‌آید.
> - `LedgerResult::decision_tally()` شمارش `bid/observe/drop` می‌دهد و خلاصهٔ live خط `decisions:` را فقط وقتی tally خالی نیست چاپ می‌کند؛ بنابراین نشست پیش‌فرض متنِ قبلی را حفظ می‌کند.

> **وضعیت P2 (FailurePolicy) — پیاده‌سازی‌شده:**
>
> - `FailureBucket`/`FailureAction`/`FailurePolicy` در `paper/ops.rs`؛ `MAX_CONSECUTIVE_FAILURES` ثابت حذف شد و `run_loop` از `ctx.failure` می‌خواند.
> - پیش‌فرض‌ها ملایم‌اند (`rpc_gap=observe`, fetch/backtest=`event`, desync=`quarantine`)؛ فقط `ledger_invariant` و `reorg_too_deep` پیش‌فرض `exit` دارند. سقف `max_consecutive_failures=5` همچنان تلاش‌ها را محدود می‌کند.
> - اجرا در حلقه: `RpcGap` هنگام poll تیپ، `FetchFailed`/`BacktestFailed` هنگام fetch/backtest، و `ReorgTooDeep` هنگام rollback (اگر عمق > ۶۴ باشد و action=`exit`، حلقه با خلاصهٔ نشست می‌ایستد). `KillSwitch` پیش‌فرض observe-only است؛ `LedgerInvariant`/`PoolStateDesync` فعلاً فقط در واژگان/اعتبارسنجی‌اند و producer حلقه ندارند.
> - پیکربندی جدید: `[paper.failure_policy]` (هر کلید اختیاری).

> **وضعیت P2 (SizingEvidence) — پیاده‌سازی‌شده:**
>
> - `SizingEvidence` روی `PaperFill.sizing` و ستون `paper_fills.sizing` ذخیره می‌شود (`detector_quote|grid_bounded:N|closed_form`).
> - `optimize_opportunities` پس از sweep، `GridBounded { steps: candidates_tried }` را روی opportunity مهر می‌زند؛ `sizing_of()` آن را به fill منتقل می‌کند.
> - خلاصهٔ live فقط وقتی حداقل یک fill غیر از `detector_quote` باشد خط `sizing:` را چاپ می‌کند و هرگز از واژهٔ «optimal» استفاده نمی‌کند.

> **وضعیت P3 (سرمایه و boot) — پیاده‌سازی‌شده:**
>
> - `CapitalPosture::Production` در paper خطای boot است. `ZeroBalance` باعث `starting_gas_wei=0`, `reserve_wei=0` و `sim.flash_loan=true` می‌شود.
> - `[paper] capital` و `[paper] kill_switch_file`؛ وجود فایل kill switch نشست را observe-only می‌کند (تشخیص/گزارش ادامه دارد، ledger نوشته نمی‌شود).
> - `PaperConfig::validate()` در `job_live` قبل از هر pass اجرا می‌شود.

> **انحراف آگاهانه از طرح اولیه:** جدول `paper_orders` علاوه بر `state` (برچسب ایندکس‌شده) ستون `state_json` دارد تا payload enum (مثل `Settled { block, net_wei }`) بدون تلف شدن round-trip شود؛ `reject_reason` هم denormalize شده تا تکراری‌های `Dropped` مستقیماً قابل کوئری باشند.

### ترتیب پیشنهادی

```mermaid
flowchart LR
    P0a[P0: DeploymentIdentity] --> P0b[P0: PaperOrder FSM]
    P0b --> P0c[P0: Incremental ledger]
    P0b --> P1a[P1: Decision vocabulary]
    P0c --> P1b[P1: PaperReconciler]
    P0c --> P1c[P1: Bid/Inclusion]
    P1a --> P2a[P2: Failure buckets]
    P1b --> P2a
    P1c --> P2a
    P2a --> P2b[P2: SizingEvidence]
    P2b --> P3a[P3: CapitalPosture]
    P3a --> P3b[P3: Boot validation]
```

P0 و P1 می‌توانند موازی شوند؛ P2 به هر دو وابسته است.

---

## ۷. الگوهای degenbot که قرض می‌گیریم

| الگو | مرجع در degenbot | کاربرد در ما |
|---|---|---|
| چرخهٔ عمر صریح | ADR-095، ADR-093 | `OpsPhase` و `PaperOpsSession` |
| دفتر ارسال | `submission_ledger.rs` | `PaperOrderState` |
| تطبیق per-head | `head_reconciliation.rs` | `PaperReconciler` |
| واژگان بستهٔ تصمیم | `backrun.rs` (`Decision`, `ObserveReason`) | `Decision` / `RejectReason` |
| سیاست شکست | `docs/failure-policy.md`، ADR-040 | `FailureBucket` / `FailureAction` |
| وضعیت سرمایه | `sim/capital.rs` (`ProbeCapital`) | `CapitalPosture` |
| شواهد اندازه | `solve/gate.rs`، ADR-108 | `SizingEvidence` |
| هویت استقرار | `execution_context.rs` | `DeploymentIdentity` |
| بودجهٔ fail-fast | `workers/budget.rs` | اعتبارسنجی boot-time |

---

## ۸. آنچه کپی نمی‌کنیم

| مورد | دلیل |
|---|---|
| `evm2` به‌جای REVM | ADR-091 در خود degenbot هم REVM را بازنشسته؛ ما روی REVM می‌مانیم |
| nonce authority / relay واقعی | در paper هیچ wireای نیست؛ فقط شکل دفتر را می‌گیریم |
| ۳۳ crate و جداسازی driver shell | برای مقیاس ما over-engineering است |
| solverهای closed-form متمرکز (CL/V4/Balancer/Curve) | فراتر از نیاز paper؛ `quoting.rs` + `optimizer.rs` کافی است |
| `ObserveOnly` به‌عنوان معادل paper | فقط journalling است و P&L مجازی ندارد |
| جدول bucket با action=`exit` برای همه‌چیز | در paper باید پیش‌فرض‌ها ملایم‌تر باشند؛ فقط `LedgerInvariant` و `ReorgTooDeep` پیش‌فرض `Exit` |

---

## ۹. سوال‌های باز

1. آیا `paper/ops.rs` باید یک task مستقل Tokio باشد یا داخل `run_loop` فعلی `jobs/live.rs` زندگی کند؟ پیشنهاد اولیه: داخل `run_loop`، چون head polling و RPC مشترک است.
2. آیا `PaperOrder` باید برای هر کاندید ساخته شود یا فقط برای کاندیدهای `Bid`؟ پیشنهاد: فقط `Bid`، و `Observe/Drop` در `PaperSkip` با `RejectReason` ثبت شوند تا حجم DB کنترل شود. **وضعیت فعلی:** نوع، FSM و `upsert_paper_order`/`paper_orders` آماده‌اند و `PaperFill.order_id` اتصال را نگه می‌دارد؛ نوشتن خودکار order در هر pass هنوز باز است چون `parent_hash` هر بلوک در `MevOpportunity` حمل نمی‌شود. تا آن زمان، caller می‌تواند order را با `upsert_paper_order` ثبت کند.
3. آیا برگشت سود سفارش‌های `Orphaned` باید wallet را به عقب ببرد یا یک counter جدا (`orphaned_profit_wei`) نگه دارد؟ پیشنهاد: هر دو، برای شفافیت گزارش.
4. آیا `SizingEvidence::GridBounded` باید `steps` را به‌صورت عددی نگه دارد یا فقط یک برچسب باشد؟ پیشنهاد: عددی، چون گزارش «بهترین در ۹ نقطه» صادقانه‌تر از «bounded» است.
5. عمق reorg: مقدار ۸ از degenbot آمده و باید با عمق journal فعلی pool state در `mev-scout` سنجیده شود. `pool/discovery/reorg.rs` الان `DEFAULT_ANCESTOR_DEPTH = 64` دارد. باید تصمیم بگیریم عمق *تشخیص* ۶۴ بماند و عمق *rewind مجاز برای ledger* ۸ باشد، یا یکی شوند.

---

## ۱۰. جمع‌بندی

چهار قرض‌گرفتنی با بالاترین بازده:

1. **`PaperOrderState` + ledger افزایشی و idempotent** — به‌جای بازمحاسبهٔ batch، هر سفارش یک‌بار apply می‌شود و مسیر کاغذی/واقعی یکی می‌ماند.
2. **`PaperReconciler` per-head با rollback خود ledger** — رفتار در reorg واقعی‌نما می‌شود و سود شاخهٔ orphan دوباره book نمی‌شود.
3. **`Decision` + `FailureBucket` بسته** — لاگ/متریک/سیاست از یک دامنهٔ نامدار می‌خوانند، نه از skipهای پراکنده.
4. **`InclusionOutcome` + bid مشتق از سود + مدل رقابت** — P&L از حالت خوش‌بینانهٔ «همه را می‌بریم» خارج می‌شود.

حسابداری موجود (`ledger.rs` / `sim.rs` / `recon.rs`) پایهٔ خوبی است و باید حفظ شود؛ تغییر اصلی، **پیچیدن آن در یک پوستهٔ عملیاتی با state صریح و افزایشی** است.
