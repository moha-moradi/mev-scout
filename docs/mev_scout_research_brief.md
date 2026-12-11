# طرح پژوهش تطبیقی، ممیزی و انتقال قابلیت‌ها به mev-scout

**نسخه:** 1.0  
**تاریخ بررسی:** ۶ دسامبر ۲۰۲۶  
**مخزن هدف:** https://github.com/moha-moradi/mev-scout  
**Branch:** `main`  
**Commit بررسی‌شده:** `a03904495f7d0068fc17b8a26b5b6577fabeca26`  
**Tree:** `433f9140acb432d5818d9cd0731fe12f19761031`  
**دامنه:** کشف و طبقه‌بندی فرصت‌های DEX/MEV، شبیه‌ساز State، اجرای REVM، موتور Live، Pool Discovery و انطباق Live با Explorer.

> **وضعیت این سند:** این یک ممیزی مقدماتیِ مبتنی بر خواندن سورس و اسناد ثبت‌شده است، نه تأیید نهایی صحت همهٔ مسیرها و نه مجوز تغییر کد. هیچ فایلی در `mev-scout` تغییر نکرده است. ایجنتی که Prompt انتهای سند را اجرا می‌کند باید همهٔ فرضیه‌ها را با Call Graph، تست و Replay مستقل تأیید یا رد کند.

---

## ۱. خلاصهٔ تصمیم مدیریتی

پیشنهاد محوری این است که **mev-scout را بازنویسی نکنیم و هیچ‌یک از مخازن خارجی را مستقیم جایگزین آن نکنیم.** کدبیس فعلی از قبل چند ویژگی مهم دارد که در نمونه‌های عمومی به‌ندرت یک‌جا دیده می‌شوند: Explorer تاریخی و شواهد‌محور، چند خانوادهٔ DEX، گراف چند-hop، state simulation، اجرای واقعی calldata از طریق REVM، Ledger و reconciliation، Live Registry با آمادگی و Freshness، تشخیص Reorg و مستندات Pool Discovery.

بیشترین ارزش منابع خارجی برای ما در انتقال **الگوهای محدود و قابل‌اندازه‌گیری** است:

1. **Degenbot:** جداسازی I/O از ریاضیات Pool، مالکیت Rust بر state، هویت typed برای Pool، state snapshot/reorg journal، و سازمان‌دهی تست‌ها و Architecture Decision Records.
2. **reth-mev:** جست‌وجوی چند مسیر روی state محلی نود با MDBX/REVM، یک DB مستقل برای هر مسیر، Deadline سخت برای حلقهٔ Optimization و ثبت diagnostics برای هر ارزیابی.
3. **adaptive-mev-router:** برابری دقیق Simulation و اجرای نهایی، آزمون Yul/Huff parity، و بهینه‌سازی calldata؛ فقط به‌عنوان الگوی Executor، نه جایگزین موتور جست‌وجو.
4. **Arby McArbface:** Batch state reads، Alloy در Hot Path، circuit breaker برای مسیرهای مکرراً ناموفق، presigned submission و observability؛ اما خود README می‌گوید سودآوری مثبت هنوز حاصل نشده است.
5. **Base Arb Bot:** حسابداری دقیق هزینهٔ L2/L1، Fee و Flash Premium به‌روز، Pending-State Simulation، Fail-closed برای دادهٔ ناقص و مرز امضای خارجی؛ ولی تست Rust/Solidity و اجرای Mainnet آن در README هنوز تأیید نشده‌اند.
6. **Flashbots و مقالات پژوهشی:** تفکیک فرصت از Inclusion، هزینهٔ رقابت، مزایا و معایب Search برون‌زنجیره‌ای در برابر Probe درون‌زنجیره‌ای، و پرهیز از خرج Gas برای حدس‌های کم‌اطمینان.

**اصل معماری پیشنهادی برای Simulator:** سه لایهٔ فعلی را حفظ و دقیق‌تر کنیم: (۱) فیلتر ارزان Detector، (۲) State Simulation سریع و متوالی برای مسیر، (۳) اجرای دقیق همان calldata و همان Executor در REVM روی State و محیط بلاک مشخص. Anvil/Fork می‌تواند لایهٔ آزمون و تأیید بیرونی باشد. این مراحل نباید در یک تابع یا یک معیار سود ادغام شوند.

**اصل معماری پیشنهادی برای Live:** Live باید یک جریان دادهٔ قابل‌ممیزی با Anchor بلاک، Hash، Parent، ترتیب تراکنش، Registry Generation، Quote Freshness و Retry/Deferral داشته باشد. دادهٔ نامطمئن نباید به‌صورت «بدون فرصت» تفسیر شود. Live فعلی در این بررسی نقش پایش و شبیه‌سازی/دفترکل دارد؛ `--exec revm` اجرای محلی است و به معنای ارسال تراکنش واقعی نیست.

---

## ۲. وضعیت فعلی mev-scout که از سورس تأیید شد

### ۲.۱ اجزای اصلی

| لایه | محل در مخزن | مسئولیت مشاهده‌شده |
|---|---|---|
| Explorer / Historical Forensics | `core/src/explorer/` | Decode، Classification، evidence، pricing، profit، rejection analysis، persistence و گزارش تاریخی |
| Detectorها | `core/src/mev/detectors/` | Two-hop، Multi-hop، Backrun، JIT، Mempool و منطق مشترک Opportunity |
| Pipeline و Scanner | `core/src/pipeline/`، `core/src/fetch/fetcher.rs` | دریافت بلاک/Receipt، Activity Scan، Replay رویدادها، فراخوانی Detectorها و مدیریت بازه |
| Pool State و Math | `core/src/pool/state/`، `core/src/pool/math/` | هویت، مدل State، Quote، Post-state، Fee و ریاضیات خانواده‌های DEX |
| Paper State Simulator | `core/src/paper/sim.rs` | شبیه‌سازی سریع مسیر روی State و Overlay، با محاسبهٔ Fill/Skip |
| Amount Optimizer | `core/src/paper/optimizer.rs` | Sweep مقدار ورودی و برخی Split Candidateها |
| REVM Execution | `core/src/exec/revm_backend.rs`، `session.rs` | ساخت Environment، Deploy محلی Executor و اجرای calldata با REVM |
| Plan و ABI | `core/src/exec/plan.rs`، `calldata.rs` | ساخت Plan و calldata برای Executor |
| Live | `core/src/jobs/live.rs` | حلقهٔ Live، Gate، Registry Refresh، Freshness، Reorg، Paper Ledger و اختیاری‌کردن State Sim/REVM |
| قرارداد اجرا | `contracts/src/FlashArbExecutor.sol` | Flash Loan از Balancer V2، اجرای Legs، Repayment و کنترل Min Profit |
| Replay / What-if | `core/src/replay/` | بازسازی State، اجرای تراکنش واقعی یا What-if و تأمین داده برای REVM |

### ۲.۲ پوشش و وضعیت State Simulation

از روی فایل‌های `core/src/pool/state/sim.rs` و `core/src/paper/sim.rs`:

- Post-state برای V2، V3-family، Curve/Balancer، Trader Joe LB و Pendle مدل شده است.
- `Metric` و `Fluid` در مسیر Post-state فعلی `None` می‌دهند و باید به‌عنوان SimPathUnavailable/Skip باقی بمانند، نه Fill فرضی.
- V3-family در Post-state مشترک برای Uniswap V3، Uniswap V4 و Pancake Infinity استفاده می‌شود. در نتیجه باید به‌صورت مستقل ثابت شود که Fee Model، Hookها، Dynamic Fee و semantics هر استقرار با این abstraction سازگار است؛ نام خانواده به‌تنهایی اثبات برابری رفتار نیست.
- Paper State Simulation از یک Overlay/Scratch استفاده می‌کند تا شکست یک Candidate State مسیرهای دیگر را خراب نکند.
- State Simulation فعلی در مسیر `SimPolicy` برای TwoHop، MultiHop و Backrun تعریف شده؛ JIT را نباید بدون بررسی مسیر مستقلی در این Simulator فرض کرد.
- در مسیرهای چندتوکنی Curve/Balancer، انتخاب Token خروجی باید از `route_tokens` دقیق گرفته شود. هر fallback که Token را صرفاً با مرتب‌سازی آدرس انتخاب کند، برای اجرای مالی قطعی کافی نیست.

### ۲.۳ الگوریتم جست‌وجو و Optimization

از Detector Multi-hop:

- ساخت Graph از Tokenها و Poolها و تشخیص چرخه با الگوریتم Bellman-Ford روی وزن‌هایی از جنس `-log(rate)` انجام می‌شود.
- مسیرهای کاندید با محدودیت Hop، تعداد Cycle، Attempt و بودجهٔ Edge مهار می‌شوند؛ این محدودیت‌ها باید همراه با میزان Truncation و Recall گزارش شوند.
- پس از فیلتر اولیه، مسیر با Quote دقیق‌تر ارزیابی می‌شود.
- برای دو Pool Constant-Product فرمول تحلیلی Optimal Input وجود دارد.
- مسیر Concentrated Liquidity با Breakpointهای Tick به نواحی Piecewise تقسیم و بهینه می‌شود.
- Curve/Balancer با Optimizer عددی عمومی ارزیابی می‌شوند.
- در مسیرهای چند-hop، Breakpointهای Hopهای Concentrated به محدودهٔ مسیر منتقل می‌شوند و تعداد آن‌ها سقف دارد.

از `core/src/paper/optimizer.rs`:

- Amount Sweep اختیاری است و به‌صورت پیش‌فرض فعال نیست.
- مقادیر کاندید بر اساس نسبت‌های BPS پیرامون مقدار Detector ساخته می‌شوند؛ این یک Grid محدود است، نه اثبات یافتن Global Optimum.
- مقدار اولیهٔ Detector باید به‌عنوان Candidate معتبر حفظ شود؛ Optimizer فقط زمانی باید جایگزینش کند که یک ارزیابی بهتر و معتبر روی State یکسان پیدا کرده باشد.
- Split Route در مسیر Live فعلی به‌عنوان Execution-ready فعال نیست؛ نباید صرفاً با روشن‌کردن یک Flag آن را فعال کرد. باید ثابت شود که دو شاخهٔ تقسیم‌شده، وضعیت Poolهای مشترک پایین‌دست را به‌صورت aggregate مصرف می‌کنند و خروجی مستقل دو Scratch از یک State یکسان را اشتباهاً جمع نمی‌زنند.

### ۲.۴ REVM و Executor

از `core/src/exec/revm_backend.rs`:

- Executor با CREATE واقعی در محیط REVM ساخته می‌شود.
- حساب Searcher در DB محلی Funding می‌شود؛ این Funding یک Override شبیه‌سازی است، نه دارایی واقعی.
- برای Opportunity Pending، State از Parent Block گرفته و محیط بلاک بعدی ساخته می‌شود.
- برای Opportunity در بلاک استخراج‌شده، تلاش می‌شود تراکنش‌ها تا `tx_index` اجرا شوند تا State در نقطهٔ مناسب بازسازی شود.
- اگر دادهٔ بلاک یا تراکنش در دسترس نباشد، در بعضی شاخه‌ها کد با Warning از State قبل از بلاک استفاده می‌کند؛ در صورت شکست دریافت BlockData، ممکن است Environment حداقلی با timestamp فرصت و base fee پیش‌فرض ساخته شود. این مسیر باید فوراً از نظر Fail-Open بودن بررسی شود؛ نتیجهٔ چنین Simی نباید به‌عنوان Sim دقیق پذیرفته شود.
- `EXEC_GAS` و Priority Fee ثابت در Backend تعریف شده‌اند. ایجنت باید بررسی کند که آیا این‌ها برای هر Chain و EVM Fork مناسب‌اند و آیا Gas/Priority Fee محاسباتی با Gas واقعی بلاک و سیاست Live یکسان است.

از قرارداد `FlashArbExecutor.sol`:

- ABI نسخهٔ ۳؛ Borrow از Balancer V2 Vault.
- انواع Leg شامل V2 exact-in، V3 exact-in، Generic Call، Wrap/Unwrap، Call with Value و Call with Transfer.
- Repayment و Min Profit روی Borrow Token اعمال می‌شود.
- Generic Call می‌تواند Target Restriction/Allowlist داشته باشد، ولی در کامنت قرارداد این کنترل برای REVM/Anvil محلی غیرفعال توصیف شده است؛ وضعیت و مسیر Deploy واقعی باید جداگانه بررسی شوند.
- `minOut` برای Generic Call به Delta واقعی Balance Token خروجی اعمال می‌شود. مقادیر MinOut در Planner باید با خطای Quote، Fee-on-transfer و تغییر State سازگار باشند.
- این قرارداد را با Routerهای دیگر مثل adaptive-mev-router یکی ندانید: یکی قرارداد اجرایی پروژه است، دیگری یک طرح جداگانهٔ Yul/Huff است.

### ۲.۵ Live Engine

از `core/src/jobs/live.rs`:

- Quote Freshness و Drift/Risk Gate وجود دارد؛ Opportunityهای منقضی یا دارای Drift/ریسک شناسایی‌شده می‌توانند رد و با علت ثبت شوند.
- Live Registry با Revision/Probe، Budget پیش از RPC، Scratch Build و اعمال اتمیک Generation طراحی شده است.
- Discovery مستمر روی بلاک‌ها انجام می‌شود و Registry Refresh با حفظ آخرین Generation سالم انجام می‌گیرد.
- Loop تغییر Hash/Parent و Reorg را دنبال می‌کند، Cursor را عقب می‌برد و State لازم را دوباره بارگذاری می‌کند.
- با این حال، ایجنت باید Anchor اولیهٔ `canonical_head`، رفتار RPC ناموفق در گپ بلاک، و معنی `Unknown` را ثابت کند؛ «نبود مدرک Reorg» نباید با «ثابت‌شدن Canonical بودن» یکی گرفته شود.
- Live فعلی تراکنش Mainnet را Broadcast نمی‌کند. `ExecMode::Revm` به اجرای محلی REVM و `Anvil` به محیط Fork مربوط است. ارسال واقعی به Builder/Relay بیرون از این مسیر قرار می‌گیرد.
- برخی مقادیر قیمت/گاز در آغاز Session Resolve می‌شوند. در یک Session بلند، ثابت ماندن base fee، priority fee، Native/USD و `sim_block` باید بررسی شود تا برآورد Net PnL با شرایط بلاک جاری اشتباه نشود.

### ۲.۶ Explorer و دادهٔ واقعی

Explorer باید Ground Truth تاریخی باقی بماند و Live نباید طبقه‌بندی‌های مستقل خود را بی‌دلیل از نو اختراع کند. سند `docs/Live ↔ Explorer Full Parity for ArbAtomic.md` حاوی یک نقشهٔ Parity و فهرستی از شکاف‌های تشخیص، Tag، Simulation، Execution و گزارش است. این سند باید در برابر کد فعلی دوباره تطبیق داده شود؛ برخی توضیحات قدیمی آن دربارهٔ پوشش State Sim ممکن است از کد فعلی عقب مانده باشند.

Benchmark ثبت‌شدهٔ Avalanche:

- Derivation Window: 47/47 فرصت مرجع mevlive در بازهٔ 3,347 بلاک؛ اما این بازه برای توسعهٔ Fixها استفاده شده و Holdout مستقل نیست.
- Fresh Holdout: 56/59 (94.9%) در 703 بلاک؛ 3 فرصت مرجع از دست رفته است.
- در همان گزارش، دو Outlier مربوط به تراکنش‌های Bundled Route وجود دارد که مرز Attribution آن‌ها باید بررسی شود.
- این نتایج یک Benchmark محدود و تاریخ‌دارند، نه تضمین Recall عمومی برای همهٔ Chainها یا همهٔ دوره‌ها.
- `docs/POOL_DISCOVERY_REDESIGN_PLAN.md` گزارش می‌کند که بخشی از Stageهای Discovery و Live Readiness پیاده شده‌اند، درحالی‌که تعدادی Benchmark تمام-universe و Evidence کامل هنوز باز هستند. این سند از نظر ارزیابی بلوغ Discovery ارزشمند است و باید همراه با فایل‌های اجرایی خوانده شود.

---

## ۳. موارد ممیزی با اولویت بالا

این موارد **یافته یا فرضیهٔ قابل‌آزمون** هستند؛ مواردی که کد فقط یک رفتار را نشان می‌دهد، خودبه‌خود باگ محسوب نمی‌شوند.

| شناسه | شدت اولیه | مورد | شواهد/فایل | آزمایش الزامی |
|---|---|---|---|---|
| M-01 | بحرانی | خطای Activity Scan ممکن است به‌صورت «بدون DEX Activity» تفسیر شود | `core/src/pipeline/scanner.rs` و `core/src/fetch/fetcher.rs::fetch_relevant` | RPC شبیه‌سازی‌شده که Window/Block مشخصی را fail می‌کند؛ اثبات اینکه خروجی نه Empty Success، بلکه Unknown/Retry/GAP است؛ کنترل integrity باید کل بازه را پوشش دهد، نه فقط Active blockهای پیدا شده |
| M-02 | بحرانی | REVM در نبود BlockData ممکن است از State قبل از بلاک و Environment حداقلی استفاده کند | `core/src/exec/revm_backend.rs::open_revm_block` | خطای RPC/DB، بلاک بدون tx، دادهٔ ناقص و Pending؛ بررسی اینکه Fill به‌شکل Sim نامعتبر برچسب می‌خورد یا اصلاً رد می‌شود |
| M-03 | بالا | مسیر Multi-token در نبود `route_tokens` ممکن است Token را با قاعدهٔ fallback انتخاب کند | `paper/sim.rs`، `pool/state/quoting.rs`، `exec/plan.rs` | Curve/Balancer با 3+ Token، همهٔ ترتیب‌ها؛ اجبار `route_tokens` و مقایسهٔ Quote/REVM |
| M-04 | بالا | V4 و Pancake Infinity از abstraction مشترک V3-family در Post-state استفاده می‌کنند | `pool/state/sim.rs`، `pool/state/quoting.rs` و math familyها | Hook فعال/غیرفعال، Dynamic Fee، protocol fee، Tick crossing و StateView در Fork واقعی؛ differential با `eth_call` و REVM |
| M-05 | بالا | Live Loop اولین Anchor Canonical را از ابتدا به شکل صریح با Head زمان Bootstrap پیوند می‌دهد یا نه؟ | `jobs/live.rs`، `canonical_head_transition` | Reorg بین Bootstrap و اولین Poll، Reorg با پرش چند بلاکی، RPC ناموفق هنگام دریافت Ancestor Hash |
| M-06 | بالا | در صورت عدم امکان تأیید Hash جد، آیا Loop با `Unknown` به پردازش ادامه می‌دهد؟ | `jobs/live.rs::run_loop` | Provider که Hash بلاک قبلی را موقتاً نمی‌دهد؛ باید Retry/Defer باشد یا دلیل Fail-open مشخص و کمّی داشته باشد |
| M-07 | بالا | Gas/Price/Simulation context که یک‌بار در آغاز Session Resolve می‌شود، در Session بلند کهنه نمی‌شود؟ | `jobs/live.rs` و `GasQuote`/Account Context | مقایسهٔ فیلدهای Base Fee، Priority، USD و Allowance در بلاک‌های متوالی؛ اختلاف PnL با Context واقعی همان بلاک |
| M-08 | بالا | در Split Route دو Scratch از یک State اولیه ساخته می‌شود؛ آیا Poolهای مشترک پایین‌دست دوبار مصرف می‌شوند؟ | `paper/optimizer.rs` | مسیرهای alternate با Pool مشترک، Poolهای مشترک چندHop، مقایسهٔ خروجی جمع‌شده با اجرای ترتیبی یک Route تجمیعی؛ قبل از فعال‌سازی Live باید برابری ثابت شود |
| M-09 | متوسط | Amount Sweep محدود به Grid کسری اطراف مقدار Detector است؛ امکان miss شدن نقطهٔ بهینه وجود دارد | `paper/optimizer.rs`، detector optimizer | مقایسهٔ با مرجع brute-force با precision کنترل‌شده، analytic، piecewise و golden-section روی corpus واقعی |
| M-10 | بالا | مرز Capability بین Detection، State Simulation و Executor یکسان نیست | `exec/plan.rs`، `paper/sim.rs`، `FlashArbExecutor.sol` | ماتریس DEX × Strategy × Simulation × Execution؛ هر unsupported باید علت typed و شمارندهٔ مشخص داشته باشد |
| M-11 | متوسط | Pending source به `eth_getBlockByNumber("pending", true)` و قابلیت Provider متکی است | `mev/detectors/mempool.rs` و RPC layer | Nodeهایی که Pending Full Tx ندارند، Pendingهای Token-only و Aggregatorها، duplicate/replacement و ordering |
| M-12 | بالا | Live فعلی Broadcast انجام نمی‌دهد؛ نباید اجرای محلی REVM با موفقیت ارسال واقعی اشتباه گرفته شود | `jobs/live.rs`، `exec/session.rs` و README | بررسی CLI/Reports و نام‌گذاری Metrics؛ تفکیک `sim_ok`، `plan_ok`، `broadcast_attempted` و `included` |
| M-13 | متوسط | Gas MinOut/Slippage و Generic Call برای Familyهای مختلف یک Threshold مشترک دارند؟ | `exec/plan.rs::MIN_OUT_BPS`، `FlashArbExecutor.sol` | Sensitivity به Fee-on-transfer، Quote rounding، Fee Model و Latency؛ هر Family policy مختص خود داشته باشد |
| M-14 | متوسط | کد و اسناد Parity/Discovery ممکن است در بعضی ادعاها از یکدیگر عقب باشند | `docs/Live ↔ Explorer Full Parity...md`، `docs/POOL_DISCOVERY_REDESIGN_PLAN.md` و سورس فعلی | برای هر claim سند، محل کد و تست فعلی را پیدا و وضعیت آن را `current/stale/planned/not-proven` ثبت کند |

### ۳.۱ قواعد Fail-Closed پیشنهادی

- عدم دریافت Hash/BlockData/Receipt، Quote ناقص، Token Identity مبهم یا Fee ناشناخته نباید به‌صورت Profit مثبت یا «No Opportunity» قطعی تفسیر شود.
- Candidate باید `Unknown/Deferred/Unverifiable/Skip` با علت دقیق داشته باشد؛ با دادهٔ ناقص به لایهٔ Execution نرود.
- `route_tokens` برای هر مسیر چندتوکنی، ورودی قطعی و دارای طول/جهت معتبر باشد؛ در غیر این صورت رد.
- هیچ Simulation موفقی بدون ثبت `state_block`, `state_hash`, `tx_position`, `timestamp`, `basefee`, `prevrandao`, `gas_limit`, `spec_id` و State provenance به‌عنوان Exact ثبت نشود.
- اختلاف در مسیر، ABI Version، Executor Bytecode یا calldata باید قبل از REVM/Fork تشخیص داده شود.

---

## ۴. مرور مخازن GitHub و میزان استفادهٔ پیشنهادی

### ۴.۱ مخازن اصلی با ارزش انتقال زیاد

#### A. Degenbot — https://github.com/BowTiedDevil/degenbot

**نقش برای ما:** مرجع معماری Rust/MEV، مدیریت Pool و مهندسی State.

نقاط قوت قابل اقتباس:
- Poolها تا حد امکان I/O-free هستند؛ State یک‌بار جمع‌آوری/ثبت می‌شود و Quote در مسیر محاسباتی شبکه‌خوانی نمی‌کند.
- هستهٔ Rust، قراردادهای Type/State و Simulation در لایه‌های جدا هستند؛ Python فقط Driver است.
- Pool Identity و Pool Builders، مسیر تشخیص خانواده را به‌صورت typed و fail-loud پیاده می‌کنند.
- Reorg Journal و `dispatch_reorg_log` به مدیریت Rollback State کمک می‌کنند.
- capability catalog، architecture gates، ADRها و consumer probes، تغییرات معماری را قابل ممیزی کرده‌اند.
- Multi-hop solve، concentrated liquidity walker، telemetry و Solver Labs برای آزمون عملکرد الهام‌بخش‌اند.

چه چیزی را مستقیم کپی نکنیم:
- موتور فعلی Degenbot در README از `evm2` استفاده می‌کند؛ با وجود ارزش معماری، موتور REVM ما را نباید بدون Benchmark با آن عوض کرد.
- ماتریس Chain/DEX آن عیناً با شبکه‌های فعلی mev-scout برابر نیست.
- Integration مربوط به Aave به معنی وجود Liquidation Searcher آماده نیست.
- تعداد فایل/Crate یا بزرگ بودن مخزن، به‌تنهایی اثبات Profitability یا امنیت نیست.

**توصیه:** از الگوی I/O-free، typed refusal، state ownership، reorg journal، ADR و differential/corpus tests استفاده کنیم؛ نه مهاجرت کامل.

#### B. reth-mev — https://github.com/AndreyMashukov/reth-mev

**نقش برای ما:** مرجع Simulation و Optimization با دسترسی نزدیک به State نود.

نقاط قوت:
- جست‌وجوی مسیر روی MDBX درون Reth و بدون round-trip به RPC خارجی.
- Read Transaction/CacheDB مستقل برای هر Candidate؛ مسیرهای موازی با State isolation.
- Deadline در هر iteration و بازگرداندن بهترین جواب تا زمان Deadline.
- APIهای `mev_searchFlashArbitrage`، `mev_simulateBackrun` و ابزار Access List.
- الگوریتم‌های Binary، Ternary، Brute Grid و Golden-section به‌صورت قابل انتخاب.
- تفکیک `state_block` از `BlockOverride`؛ یعنی State snapshot با محیط EVM اشتباه نشود.
- برای Backrun، ترتیب Commit شدن Victimها و Fresh DB در Search به‌صورت مستقل مدل می‌شود.

محدودیت:
- این یک Custom Reth Node و Search API است، نه اسکنر/Pool Discovery/بات کامل.
- قفل‌شدن به نسخهٔ Reth، هزینهٔ عملیاتی و نگهداری دارد.
- فرض‌های یکنوایی/تک‌قله‌ای هر الگوریتم Search باید روی objective هر مسیر اثبات شوند.

**توصیه:** ابتدا الگوی `SearchContext`، Deadline، State isolation و per-route diagnostics را در همین سرویس فعلی اعمال کنیم؛ Custom Reth را فقط پس از اثبات اینکه RPC/DB latency محدودیت غالب است در آزمایش جداگانه بسازیم.

#### C. adaptive-mev-router — https://github.com/AndreyMashukov/adaptive-mev-router

**نقش برای ما:** مرجع Executor، calldata و parity میان Simulation و اجرای On-chain.

نقاط قوت:
- Executor با opcodeهای فشرده در Yul و Huff.
- تست‌های parity که هر سناریو را روی هر دو پیاده‌سازی اجرا می‌کنند.
- بعضی مقادیر ورودی را از Balance زمان اجرا می‌خواند و در V2 می‌تواند amountOut را در قرارداد محاسبه کند؛ این کاهش stale amount و calldata می‌دهد.
- RouteSimulator/GreedySimulator در Solidity برای `eth_call`، همان byte stream نهایی را بازسازی می‌کنند.
- DEXهای متعدد از V2/V3/V4 تا Balancer/Curve/Fluid/DODO را هدف گرفته است.

محدودیت:
- این Executor است، نه Searcher یا Pool Discovery.
- هر opcode، callback، approval و dynamic `amountIn=0` سطح جدیدی از ریسک دارد.
- طراحی آن با `FlashArbExecutor` فعلی یکسان نیست؛ ادغام باید بر اساس مقایسهٔ ABI، Security و Gas Cost باشد.

**توصیه:** فعلاً فقط مفهوم «یک Plan واحد → یک calldata واحد → Simulation دقیق همان calldata» و تست Yul/Huff parity را اقتباس کنیم. مهاجرت به opcode dispatcher یک پروژهٔ مستقل است.

#### D. Arby McArbface — https://github.com/mythorath/Arby_McArbface-BSC-BASE-FlashLoan-Arbitrage

**نقش برای ما:** مرجع Rust/Alloy، batch reads، pending، builder submission و عملیات.

نقاط قوت:
- Batch کردن State Poolها با قرارداد `StateReader` به‌جای RPC جداگانه برای هر Pool.
- معماری جداگانه برای core math، state refresher، paths، sim، submit، mempool و runner.
- closed loop دو و سه Hop و بهینه‌سازی ورودی با ternary search.
- circuit breaker برای مسیرهایی که مکرراً revert می‌شوند.
- tiered builder submission و presigned calldata pool.
- Metrics برای Scan Latency، candidate، submit، land، revert و builder rejection.

محدودیت‌های خود نویسنده:
- پروژه در README سودآوری مثبت را گزارش نمی‌کند.
- نویسنده گزارش می‌کند Force-fire smoke در BSC با `InsufficientProfit` برگشت خورده؛ این برای اثبات چرخهٔ فنی مفید است اما اثبات سودآوری نیست.
- پوشش Pool و Path محدود است و Decoderهای Aggregator/Universal Router ناقص‌اند.
- مزیت‌های latency و counts در README خودگزارش‌شده‌اند و باید جداگانه بازتولید شوند.

**توصیه:** الگوی StateReader/Batch RPC، Circuit Breaker، Metrics و Builder Attempt Ledger را بگیریم؛ پوشش مسیر و سودآوری ادعایی را نه.

#### E. base-arb-bot — https://github.com/lexchapoo/base-arb-bot

**نقش برای ما:** مرجع Fee Accounting، Pending-State، fail-closed و external signing.

نقاط قوت مستندشده:
- Pending Logs/Flashblocks، Dedup و Subgraph discovery محدود.
- قیمت‌گذاری روی Pending State و Re-quote قبل از ساخت calldata.
- خواندن Premium/Availability و Aave Flash Loan state در لحظه.
- محاسبهٔ جداگانهٔ L2 gas و L1 fee با Base GasPriceOracle، سپس تبدیل هزینه به Token مسیر.
- Simulation نهایی exact calldata و `eth_estimateGas` روی Pending state.
- اگر Price/Token/Pool liquidity یا Protocol State قابل‌دستیابی نباشد، Candidate block می‌شود.
- External signer و عدم پذیرش Raw Private Key در process.

محدودیت خود مخزن:
- در README وضعیت Validation می‌گوید Python tests اجرا شده‌اند، اما Rust compile و Foundry tests در محیط Builder قابل اجرا نبوده‌اند؛ Live Route و Funded Submission هم انجام نشده است.
- اختصاصی Base/Flashblocks است و مدل Fee/L1 را نباید عیناً به Avalanche تعمیم داد.

**توصیه:** Fee accounting و fail-closed را به‌عنوان الگو اقتباس کنیم؛ نه اینکه وضعیت پروژه را Production-ready فرض کنیم.

### ۴.۲ مخازن آموزشی یا محدود

| مخزن | قوت مفید | چرا پایهٔ اصلی نباشد؟ |
|---|---|---|
| [theoxfaber/mev-arbitrage-bot](https://github.com/theoxfaber/mev-arbitrage-bot) | SPFA/SCC، چند Relay، Aave V3، تشخیص pending و معماری قابل مطالعه | محدودیت‌های خودش می‌گوید Curve/Balancer فقط Simulation، فقط V2/V3 Execution، Universal Router ناقص و State Drift باقیمانده دارد |
| [flashbots/simple-cyclic-arb](https://github.com/flashbots/simple-cyclic-arb) | نمونهٔ تمیز Rust، Golden-section روی چرخهٔ Uniswap V2، Integer AMM Math و Dry-run | عمداً Minimal و V2-only است؛ نه چند DEX و نه Mempool/Builder/Pool Discovery حرفه‌ای |
| [flashbots/hindsight](https://github.com/flashbots/hindsight) | Historical MEV-Share analysis، Fork کردن بلاک، شبیه‌سازی Victim و یافتن اندازهٔ بهینهٔ Backrun | بیشتر ابزار تحلیل تاریخی/Research است، نه Live Searcher مستمر |
| [paradigmxyz/artemis](https://github.com/paradigmxyz/artemis) | معماری Collector → Strategy → Executor و Event-driven design | Framework است؛ نمونهٔ مستند آن NFT Arbitrage است، نه یک DEX Arbitrage Searcher آماده |
| [RenatoDev3/rusty-john](https://github.com/RenatoDev3/rusty-john) | نمونهٔ کوچک Rust برای Pair matching و چرخهٔ آربیتراژ | نویسنده آن را ساده‌شده و آموزشی معرفی می‌کند؛ حجم ورودی ثابت و بهینه‌سازی/گس/پوشش محدود |
| [priteeranjan/enhanced-arbitrage-bot](https://github.com/priteeranjan/enhanced-arbitrage-bot) | ایدهٔ Multi-DEX و Aave V3/Flashbots در Arbitrum | README معماری مخلوط JavaScript/Node و Rust دارد و ادعاهای latency/Production باید از روی سورس و CI تأیید شوند |
| [nikshev/unstuck](https://github.com/nikshev/unstuck) | درس‌ها و بازسازی‌های MEV روی Anvil/Fork خصوصی | منبع آموزشی، نه موتور معاملاتی |
| [Velocity-BPA/Cross-DEX-Arbitrage-Bot](https://github.com/Velocity-BPA/Cross-DEX-Arbitrage-Bot) | Analytics، Paper mode و Monitoring | N8N/Airtable و Cross-market; برای hot path و on-chain EVM Searcher مناسب نیست |

---

## ۵. مرور مقالات و پژوهش‌ها: چه چیزی را باید یاد بگیریم؟

### ۵.۱ Flashbots Collective — The Faint Sound of a Money Printer (پنج قسمت، ۲۰۲۶)

این سری از روی Bytecode و رفتار آن‌چین یک Bot تأییدنشده روی Arbitrum را Reverse Engineer می‌کند. این نمونه «حقیقت کل بازار» نیست، اما یکی از منابع نادری است که هزینهٔ واقعی، الگوی Probe، calldata و math داخلی یک بات را مرحله‌به‌مرحله تحلیل می‌کند.

1. [Part 1 — How a MEV Bot Hunts Without a Mempool](https://collective.flashbots.net/t/how-a-mev-bot-hunts-without-a-mempool/5882) — ۴ اوت ۲۰۲۶. رفتار Burst/Sleep و Blind Arbitrage. در یک Burst گزارش‌شده: 1,984 تراکنش، 8 اجرای سودآور، $6.55 revenue و $2.53 net پس از Gas. این آمار مربوط به نمونهٔ بررسی‌شده است، نه benchmark عمومی.
2. [Part 2 — Hidden in Plain Calldata](https://collective.flashbots.net/t/hidden-in-plain-calldata/5899) — ۱۱ اوت ۲۰۲۶. ساختار Calldata فشرده/Obfuscated و Grammar مسیر؛ نشان می‌دهد یک قرارداد می‌تواند منطق انتخاب و اجرای Path را از یک Payload خاص Decode کند.
3. [Part 3 — Calculus Running on Fumes](https://collective.flashbots.net/t/calculus-running-on-fumes/5922) — ۱۸ اوت ۲۰۲۶. بازسازی محاسبات Integer و طراحی ارزیابی مسیر با هزینهٔ کم.
4. [Part 4 — Greed Is Good, With One Exception](https://collective.flashbots.net/t/greed-is-good-with-one-exception/5941) — ۲۵ اوت ۲۰۲۶. وجود `ln()`/`exp()` دست‌ساز، فیلتر Marginal/Spot ارزان و فعال‌کردن Golden-section فقط برای Candidateهای امیدوارکننده؛ Search دقیق تا ۱۹ ارزیابی در نمونهٔ توضیح‌داده‌شده.
5. [Part 5 — Blind Spots of a Blind Arb Bot](https://collective.flashbots.net/t/blind-spots-of-a-blind-arb-bot/5971) — ۱ سپتامبر ۲۰۲۶. پوشش Pool محدود، هزینهٔ افزودهٔ هر Pool در Hot Path، و Trade-off میان Coverage و هزینهٔ هر Probe.

**درس برای mev-scout:** مرحلهٔ ارزان باید اکثر مسیرها را حذف کند؛ اما جست‌وجوی expensive/REVM فقط برای Candidateهای دارای ارزش انجام شود. Coverage بیشتر همیشه بدون هزینه نیست: هر Pool جدید، State Refresh، Graph Edge، Candidate Route، حافظه و Simulation بیشتری می‌طلبد. از طرف دیگر، محدودیت Coverage باید با Recall اندازه‌گیری شود تا بهانه‌ای برای ندیدن فرصت‌های سودآور نشود.

### ۵.۲ Building an Arbitrage Bot — Emile Amajar / Block Magnates

- [Article 0 — Introduction to MEV bots](https://medium.com/block-magnates/building-an-arbitrage-bot-introduction-to-mev-bots-article-0-n-cb439da58651) — ۱ ژوئن ۲۰۲۳.
- [Article 1 — AMMs and Uniswap V2](https://medium.com/block-magnates/building-an-arbitrage-bot-automated-market-makers-and-uniswap-article-1-n-2d208215d8c2) — ۲ ژوئن ۲۰۲۳.
- [Article 2 — Efficient Reading of Pool Prices](https://medium.com/block-magnates/building-an-arbitrage-bot-efficient-reading-of-pool-prices-article-2-n-166c83c17a69) — ۱۱ ژوئن ۲۰۲۳.
- [Article 3 — Finding Arbitrage Opportunities](https://medium.com/block-magnates/building-an-arbitrage-bot-finding-arbitrage-opportunities-article-3-n-1ea3c5e0b8ca) — ۲۶ ژوئن ۲۰۲۳.

نکات کلیدی:
- Article 2 به‌جای هزاران `getReserves()`، یک قرارداد Batch Reader می‌سازد و هشدار می‌دهد تعداد زیاد Poolها باید به Chunkهای کوچک‌تر تقسیم شود تا `eth_call` Timeout نشود.
- Article 3 فرمول تحلیلی Optimal Input را برای دو Pool Constant-Product استخراج می‌کند؛ این برای Two-hop V2 مفید است اما برای V3/Curve/Balancer/Hooks قابل تعمیم مستقیم نیست.
- همان مقاله تصریح می‌کند Profit ناخالص نهایی نیست؛ ابتدا Gas lower-bound برای حذف سریع فرصت‌های بد استفاده می‌شود و سپس فقط تعداد کمی Opportunity با `eth_call` دقیق ارزیابی می‌شوند.
- مثال ثابت 107k Gas برای دو V2 swap مربوط به سال ۲۰۲۳ است؛ در پروژهٔ ما فقط به‌عنوان ایدهٔ Pre-filter استفاده شود، نه عدد ثابت Production.

**درس برای mev-scout:** فرمول‌های بستهٔ خاص خانواده را حفظ کنیم، ولی به‌عنوان Optimizer family-specific. Batch RPC نیز باید با سقف اندازه و retry محدود همراه باشد. عدد Gas باید با Family، Chain و calldata واقعی اندازه‌گیری شود.

### ۵.۳ Solid Quant — Whack-A-Mole و تجربهٔ مطالعه MEV

- [What I Learned After a Month of Intensive MEV Bot Study](https://medium.com/@solidquant/what-i-learned-from-a-month-of-intensive-mev-bot-study-38a4e357da0b) — ۲۸ ژوئن ۲۰۲۳.
- [How I Built My First DEX Arbitrage Bot: Whack-A-Mole](https://medium.com/@solidquant/how-i-built-my-first-mev-arbitrage-bot-introducing-whack-a-mole-66d91657152e) — ۱۹ ژوئیه ۲۰۲۳.

Whack-A-Mole اجزای مهم یک Searcher را به شکل یک نمونهٔ واحد نشان می‌دهد: cyclic path finder، event stream، gas estimator، online swap simulator، multi-DEX contract، Flashbots execution و monitoring.

درس بزرگ این مقاله برای ما، محدودیت Online RPC Simulation است: نویسنده از کندی هر RPC Simulation و سپس نیاز به ساخت Offline V2/V3 simulator می‌گوید. مثال اقتصادی‌اش نیز روشن است: سود حداکثری حدود 0.35 USDT در مقابل حدود $15 هزینهٔ Gas تخمینی در آن زمان. این مثال قدیمی است، اما اصل «گس و Net PnL پیش از اجرا» همچنان معتبر است.

### ۵.۴ Blocknative / Sinan Tekin

[Beginner's Guide to an MEV Bot: Creating an Arbitrage Bot on Ethereum Mainnet](https://zith-eth.medium.com/beginners-guide-to-an-mev-bot-creating-an-arbitrage-bot-on-ethereum-mainnet-a70e9a4d53c7) — ۱۱ آوریل ۲۰۲۲.

نویسنده تجربه می‌کند که یک Bot ساده با وجود یافتن Opportunity ممکن است رقابت را ببازد. او برای Gas و Builder/Relay tip برآورد ثابت و arbitrary به کار برده و توضیح می‌دهد که قراردادهای رقبا Gas-efficient‌تر بوده‌اند؛ Flash Swap نیز همیشه از استفاده از سرمایهٔ موجود ارزان‌تر نیست.

**درس:** تخمین‌های ثابت و arbitrary را در mev-scout به‌عنوان Fee حقیقت نپذیریم؛ Gas، tip و Builder payment باید جدا و با Evidence گزارش شوند. تفاوت Simulation success و Inclusion success باید صریح باشد.

### ۵.۵ تحلیل یک تراکنش واقعی

[Analyzing an MEV Bot’s Arbitrage on Ethereum](https://medium.com/@etdu/analyzing-an-mev-bots-arbitrage-on-ethereum-c6980cfd347) — ۱ اوت ۲۰۲۲.

یک تراکنش واقعی Uniswap V2/V3 را با Parity Trace و Decode کردن calldata تحلیل می‌کند. برای طراحی Transaction/Trace Analyzer و مقایسهٔ predicted route با realized route مفید است.

### ۵.۶ Multi-Protocol AMM Math

[Building a Multi-Protocol Arbitrage Bot](https://medium.com/@suyashnyn1/building-a-multi-protocol-arbitrage-bot-c8af44f2bfb9) — ۲۸ اکتبر ۲۰۲۵.

ایدهٔ ArbRs یک low-level math library برای خانواده‌های مختلف DEX است. مقاله دربارهٔ تفاوت منحنی‌های AMM، خصوصاً Curve و Balancer و لزوم جدا کردن protocol math است. خود نویسنده می‌گوید انتشار Library دارای Execution را به‌دلیل مسئولیت امنیتی متوقف کرده است؛ بنابراین آن را منبع طراحی و نه یک کتابخانهٔ Production قابل نصب بدانیم.

### ۵.۷ پژوهش‌های دانشگاهی

| مقاله | ارزش مستقیم برای پروژه | محدودیت تعمیم |
|---|---|---|
| [To Wait or to Probe: Arbitrage Competition on High-Throughput Blockchains](https://drops.dagstuhl.de/entities/document/10.4230/LIPIcs.AFT.2026.24) — AFT 2026 | اندازه‌گیری Search هدفمند خارج از زنجیره در برابر Probeهای تکراری درون‌زنجیره‌ای؛ در نمونهٔ Base از ژوئن ۲۰۲۵ تا فوریهٔ ۲۰۲۶، روش probabilistic سهم 23% فعالیت آربیتراژ ولی 95% spam و 20% مصرف Gas را داشته است | دادهٔ Base است و نباید به Avalanche/Ethereum تعمیم آماری مستقیم داد |
| [Flash Boys 2.0](https://arxiv.org/abs/1904.05234) — ۲۰۱۹ / IEEE S&P 2020 | پایهٔ تحلیل Priority Gas Auction، رقابت بر سر ترتیب تراکنش و اثر latency/fee روی Searcher | معماری Builder امروز از ۲۰۱۹ تغییر کرده؛ برای مبانی اقتصادی بخوانیم، نه API فعلی |
| [Rolling in the Shadows](https://arxiv.org/abs/2405.00138) — CCS 2024 | مقایسهٔ MEV روی Ethereum و Rollupهایی مانند Arbitrum، Optimism و zkSync؛ اهمیت تفاوت mempool/sequencer و نسبت هزینه/سود | همهٔ MEVها Arbitrage نیستند و نتایج هر L2 متفاوت است |
| [On Arbitrage in Single- and Multi-token Uniswap Markets](https://dash.harvard.edu/entities/publication/1862c401-77c2-411e-b7f2-be6d718c2190) — ۲۰۲۴ | مبانی الگوریتمی/ریاضی برای چرخه‌های Uniswap و تعمیم چندتوکنی | Thesis دانشگاهی است؛ به‌عنوان منبع روش و الگوریتم، نه لزوماً paper داوری‌شده |
| [Towards Understanding and Characterizing the Arbitrage Bot Scam in the Wild](https://arxiv.org/abs/2310.12306) — ۲۰۲۳ | غربالگری مخازن، قراردادها و ویدیوهای کلاهبرداری؛ تشخیص وعدهٔ سود و قرارداد مشکوک | برای الگوریتم آربیتراژ نیست؛ برای امنیت زنجیرهٔ تأمین نرم‌افزار مفید است |

### ۵.۸ مستندات رسمی Flashbots

- [Searcher Quick Start](https://docs.flashbots.net/flashbots-auction/quick-start)
- [MEV-Share Getting Started](https://docs.flashbots.net/flashbots-mev-share/searchers/getting-started)
- [Understanding Bundles](https://docs.flashbots.net/flashbots-mev-share/searchers/understanding-bundles)
- [Sending Bundles](https://docs.flashbots.net/flashbots-mev-share/searchers/sending-bundles)
- [Debugging Bundles](https://docs.flashbots.net/flashbots-mev-share/searchers/debugging)
- [Flashbots Searchers Forum](https://collective.flashbots.net/c/searchers/12)

MEV-Share Node فقط Hintهای انتخابی منتشر می‌کند؛ آن را با دسترسی کامل به Pending Mempool یکی ندانیم. Bundleها ترتیب، inclusion range و privacy settings دارند. Debug Simulation باید با State Block نزدیک به زمان اجرای واقعی تراکنش هدف انجام شود. استفادهٔ واقعی از Flashbots Auction عمدتاً برای Ethereum مناسب است؛ برای Avalanche/Base/Arbitrum باید Builder/Sequencer و private orderflow مخصوص هر شبکه بررسی شود.

---

## ۶. طرح معماری پیشنهادی برای Simulator

### ۶.۱ چهار سطح Simulation

| سطح | وظیفه | ورودی | خروجی | زمان/هزینه |
|---|---|---|---|---|
| S0 — Detector prefilter | حذف فوری چرخه‌های بد با Marginal Rate، حدود Fee و Pool liquidity | Snapshot و گراف | Candidateهای سبک | بسیار کم |
| S1 — Exact state quote | Quote عددصحیح هر Hop، اعمال Post-state ترتیبی، بهینه‌سازی Amount | Snapshot دقیق Poolها، token path، fee/tax/rates | خروجی، state delta، gross profit | کم تا متوسط |
| S2 — REVM exact transaction | اجرای همان ABI، همان Executor Bytecode و همان calldata روی State و EVM Env هدف | State block/hash، tx position یا pending overlay، block env، ExecPlan | success/revert، return delta، gas، revert data | زیادتر اما authoritative برای execution semantics |
| S3 — Fork / external acceptance | تأیید با Anvil/Fork یا Node-side sim برای سناریوهای نهایی | همان tx و target block | اختلاف نهایی و diagnostics | کم‌فراوانی، خارج از Hot Path |

**قانون:** S1 و S2 دو ادعای جدا هستند. S1 می‌گوید مدل Pool و ترتیب Swaps چه خروجی می‌دهند؛ S2 می‌گوید قرارداد واقعی در EVM و شرایط واقعی بلاک چه می‌کند. S1 هرگز جایگزین S2 برای مسیرهای حساس نشود.

### ۶.۲ State و Environment باید کامل و قابل ردیابی باشد

هر رکورد Simulation حداقل باید این Context را ذخیره کند:

- chain_id، block_number، block_hash، parent_hash، tx_index یا Pending Position؛
- timestamp، base_fee، priority fee policy، gas_limit، coinbase، prevRandao، EVM Spec/Fork؛
- Pool identity canonical، نوع protocol، PoolManager/PoolId برای Singletonها، Pool State و block provenance؛
- token addresses، decimals، Fee-on-transfer estimate و confidence، rebasing/rate-provider/cache، Dynamic Fee و Hook state در صورت پشتیبانی؛
- مسیر کامل tokenها (`route_tokens`)، جهت هر Hop، مقدار ورودی و خروجی هر Hop، fee و impact؛
- Flash Loan provider، premium و availability در همان block؛
- calldata hash، Executor ABI version و bytecode hash؛
- gross profit، gas used، L1/L2 fee در صورت وجود، priority bid/bribe/builder payment، native-price source/age و net profit؛
- Simulation status، revert reason، unknown/missing evidence، deadline hit و elapsed time.

### ۶.۳ Invariantهای حیاتی

1. **Same Plan, Same Calldata:** Plan مورد استفاده برای محاسبهٔ هزینه و سود، دقیقاً همان Plan و ABI باشد که REVM اجرا می‌کند.
2. **Same State Anchor:** Paper Sim و REVM برای Candidate مقایسه‌شده از یک Block Hash، همان Tx Position و همان Pending Overlay استفاده کنند.
3. **Sequential Pool Consumption:** اگر یک Pool چند بار در مسیر یا مسیرهای ترکیبی استفاده می‌شود، Quote بعدی باید Post-state قبلی را ببیند.
4. **No Guessing:** Token خروجی Multi-token pool، Fee Model، Price USD یا Block Environment نباید به‌صورت خاموش حدس زده شود.
5. **Typed Unsupported:** هر ترکیب Pool × Strategy × Simulation × Executor باید یا پشتیبانی‌شده باشد یا با علت واضح Skip شود.
6. **No False Success on Missing Data:** نبود BlockData/Receipt/Log/Pool State نباید Simulation موفق یا No Opportunity تولید کند.
7. **Deterministic replay:** یک Fixture ثابت در اجرای دوباره، خروجی یکسان یا تفاوت توضیح‌داده‌شده داشته باشد.
8. **Differential truth:** خروجی سریع State Sim با REVM و در موارد منتخب با Fork/eth_call مقایسه شود.

### ۶.۴ بهینه‌سازی حجم ورودی

- V2 دو-Hop: فرمول تحلیلی closed-form را در کنار integer search تست کنیم.
- V3/V4/Infinity: Piecewise بر اساس Tick/Range؛ Hook و Dynamic Fee فقط وقتی exact quote در دسترس است.
- Curve/Balancer: روش‌های Generic/Golden-section تنها پس از اثبات shape مناسب objective؛ rate-provider/stale-cache و Weighted/Stable/Composable variationها باید در State مدل شوند.
- Multi-hop: تابع سود کل Route باید هر بار مسیر را به‌صورت ترتیبی با State mutations واقعی Quote کند. مشتق یا breakpoint یک Hop به‌تنهایی کل مسیر را تعیین نمی‌کند.
- Non-smooth/fee tiers/taxes: ternary یا golden-section بدون تست unimodality تضمین Global Optimum نمی‌دهد. Brute/grid برای corpus یا oracle test به‌عنوان مقایسه حفظ شود.
- Detector amount همیشه baseline/ incumbent بماند؛ Optimizer نباید به‌خاطر timeout یا دادهٔ ناقص آن را به یک Candidate بدتر تبدیل کند.
- هر Optimizer باید iteration cap، time budget، best-so-far، reason for stop و diagnostics داشته باشد.

---

## ۷. طرح معماری پیشنهادی برای Live Engine

### ۷.۱ Ingestion و Canonicality

- NewHeads/WebSocket یا block notification را به‌عنوان fast path ارزیابی کن؛ polling را fallback و health check نگه دار.
- هر Block Event باید Hash/Parent/Number داشته باشد. Cursor فقط پس از fetch، integrity check، replay و commit موفق advance شود.
- `eth_getLogs`، `eth_getBlockReceipts` و Receipt batch هرکدام Capability Probe و per-chain adapter داشته باشند.
- Failure یک Window/Block باید به `gap`/`unknown` تبدیل شود، نه `empty activity`.
- Reorg باید به یک ancestor تأییدشده rewind کند؛ وقتی ancestor/hash قابل تأیید نیست، Replay را Deferred کن.
- هر provider باید latency، rate limit، error class و stale head را گزارش کند؛ failover بدون مخلوط کردن State از دو Snapshot غیرهمگن انجام شود.

### ۷.۲ Pending و Private Orderflow

- `eth_getBlockByNumber("pending", true)` یک قابلیت یکنواخت نیست؛ provider و chain matrix برای Full Pending Tx، Hash-only، pendingLogs، Flashblocks یا Sequencer Feed بساز.
- MEV-Share Hintها بخشی از داده‌اند؛ private orderflow را به‌عنوان «همهٔ Pending» تفسیر نکن.
- Pending source باید replacement، duplicate، dropped، ordering و provider disagreement را مدیریت کند.
- اگر Trigger فعلی فقط native-value بزرگ را برای بخشی از Pending Backrun می‌گیرد، Candidate Token-only/Aggregator و فراخوانی واقعی آن را با تست ممیزی کن؛ فرض نکن ordinary pending detector همهٔ آن‌ها را می‌بیند.

### ۷.۳ Pool Registry و Admission

- Master Inventory از Execution-ready Inventory جدا باشد.
- مراحل `discovered → identity verified → state init → quote verified → simulation verified → execution ready` را با Evidence و زمان/Block ثبت کن.
- Budgetهای RPC/Memory/Pool باید پیش از RPC اعمال شوند و هر defer با دلیل و Registry Generation persist شود.
- Source external فقط bootstrap/enrichment باشد؛ on-chain event/indexer داخلی مرجع canonical بماند.
- محدودیت Pool/TVL باید با Coverage Recall ارزیابی شود، نه صرفاً تعداد Pool.

### ۷.۴ Observability

Metrics ضروری:
- head age، block lag، fetch lag، event-to-detector latency، replay latency؛
- getLogs/receipt error rate، missing blocks، gap recovery count، reorg count، unknown-head count؛
- pool state age و block provenance، quote age/drift، registry generation و staged deferrals؛
- candidate count by strategy/DEX/hops، graph truncation، S0/S1/S2 drop reasons؛
- REVM success/revert by family, revert reason, gas p50/p95/p99؛
- Paper-vs-REVM mismatch، quote deviation، calldata mismatch؛
- builder attempts, submit latency, inclusion rate, landed/reverted/unincluded, priority spend و net PnL؛
- dropped event/ring overflow/queue saturation و provider disagreement.

---

## ۸. Roadmap پیشنهادی و معیار پذیرش

### P0 — Correctness و Data Integrity

- M-01 تا M-07 را با تست قطعی تأیید/رد کن.
- تمام Failureهای Fetch/Logs/BlockData باید observable و retryable باشند.
- Unknown/Incomplete Context در Simulator باید fail-closed شود.
- هیچ تغییری در رفتار Live/Execution بدون acceptance test انجام نشود.

**معیار عبور:** هیچ خطای RPC در تست injection به false-empty یا accepted fill تبدیل نشود؛ reorg بین bootstrap و loop از دست نرود؛ REVM با BlockData جعلی به‌عنوان Exact ثبت نشود.

### P1 — Simulator Differential Harness

- corpus ثابت از دو-hop، multi-hop، V2/V3/V4، Curve/Balancer، LB/Pendle و edge cases.
- مقایسهٔ `quote_dir`، `quote_swap_post`، paper walk، planner و REVM.
- هر mismatch با نوع خطا، Amount، token path، block و pool-state ذخیره شود.

**معیار عبور:** exactness تعریف‌شده برای familyهای supported؛ همهٔ familyهای unsupported شمارش‌شده و typed skip؛ calldata/ABI/Executor version parity.

### P2 — Optimizer

- Benchmark تحلیلی V2 در برابر exhaustive integer scan؛ V3 segmented در برابر oracle scan؛ Generic family در برابر dense grid.
- هزینهٔ هر evaluator و دقت/زمان، p50/p95.
- تست unimodality و چندقله‌ای بودن برای هر class.

**معیار عبور:** خروجی حداقل به خوبی baseline Detector؛ timeout باعث انتخاب Candidate نامعتبر نشود؛ بهبود net expected value بدون افزایش بیش از حد CPU.

### P3 — Live Event Plane

- Anchor اولیه، reorg gap، event source adapter، no-false-negative handling و retry.
- block-by-block vs newHeads/pending metrics.
- Pending provider capability matrix و Test Harness.

**معیار عبور:** هیچ Block gap پنهان؛ state generation با hash معلوم؛ replay تکرارپذیر و reorg-safe؛ metrics برای همهٔ rejectionها.

### P4 — Executor و Venue Coverage

- ماتریس DEX execution؛ هر Venue که Detection می‌کند ولی Execution ندارد باید آشکار و در UI/Report قابل شمارش باشد.
- generic calldata ABI golden tests؛ fork tests per venue؛ approval/allowlist/transfer delta/repayment/reentrancy tests.
- برآورد Gas و minOut به تفکیک venue.

**معیار عبور:** هیچ fill با مسیر ناقص؛ minOut مبتنی بر quote معتبر و margin مشخص؛ ABI version check؛ عدم وجود target آزاد در Deployment production.

### P5 — Competitive Submission (فقط پس از تأیید دامنهٔ Live Broadcast)

- per-chain builder/relay/sequencer adapters؛ fee bidding؛ private orderflow.
- external signer/HSM یا آدرس جدا برای Auth; no raw private key.
- bundle simulation، target block range، replacement/cancel policy و inclusion analytics.

**معیار عبور:** Dry-run و paper کاملاً تفکیک‌شده؛ کلید و signer از process اسکنر جدا؛ هیچ ارسال واقعی بدون اختیار صریح کاربر/اپراتور؛ PnL واقعی جدا از predicted PnL.

### P6 — In-node Search (اختیاری)

- ابتدا پروفایل‌گیری: ثابت کن RPC round trips یا State DB access bottleneck است.
- در محیط جدا، prototype local REVM/MDBX read API با batch path search بساز.
- مقایسه با معماری فعلی از نظر latency، state consistency، maintenance و node complexity.

**معیار عبور:** برتری اندازه‌گیری‌شده روی corpus و chain هدف، با parity کامل؛ صرفاً کم بودن latency کافی نیست.

---

## ۹. منابع و اولویت مطالعه

### P0 — بخوان و در Design Review استفاده کن

- Flashbots Collective Part 1–5؛ مخصوصاً Part 4 و 5.
- AFT 2026: To Wait or to Probe.
- Degenbot: README، `docs/capabilities.md`، pool builder/solver/engine docs.
- reth-mev: README و `src/rpc/search.rs` و RPC docs.
- adaptive-mev-router: README، Yul/Huff implementation و parity tests.
- Flashbots official docs: bundle semantics، MEV-Share hints، simulation/debugging.

### P1 — برای Simulator و Math

- Block Magnates Articles 1–3.
- SolidQuant Whack-A-Mole.
- ArbRs / Multi-Protocol Math.
- Flashbots simple-cyclic-arb.
- Harvard Uniswap single/multi-token arbitrage thesis.

### P2 — برای عملیات، شکست و امنیت

- Arby McArbface.
- Base Arb Bot.
- Blocknative tutorial.
- ET transaction trace analysis.
- Flash Boys 2.0.
- Rolling in the Shadows.
- MEV bot scam paper.
- Hindsight، Artemis، rusty-john، 0xUnstuck.

---

## ۱۰. Prompt کامل برای ایجنت پژوهش و ممیزی

متن Prompt قابل کپی در فایل جداگانهٔ `mev_scout_agent_prompt.md` نیز آمده است. نسخهٔ کامل آن در همان فایل قرار دارد تا مستقیماً به Agent داده شود. Agent باید **Research-Only** را به‌عنوان فاز اول اجرا کند و تا دریافت مجوز صریح هیچ کدی را تغییر ندهد.

---

## ۱۱. مراجع اصلی

### مخازن

- https://github.com/moha-moradi/mev-scout
- https://github.com/BowTiedDevil/degenbot
- https://github.com/AndreyMashukov/reth-mev
- https://github.com/AndreyMashukov/adaptive-mev-router
- https://github.com/mythorath/Arby_McArbface-BSC-BASE-FlashLoan-Arbitrage
- https://github.com/theoxfaber/mev-arbitrage-bot
- https://github.com/lexchapoo/base-arb-bot
- https://github.com/flashbots/simple-cyclic-arb
- https://github.com/flashbots/hindsight
- https://github.com/paradigmxyz/artemis
- https://github.com/RenatoDev3/rusty-john
- https://github.com/priteeranjan/enhanced-arbitrage-bot
- https://github.com/nikshev/unstuck
- https://github.com/Velocity-BPA/Cross-DEX-Arbitrage-Bot

### مقالات/پژوهش‌ها/مستندات

- https://collective.flashbots.net/t/how-a-mev-bot-hunts-without-a-mempool/5882
- https://collective.flashbots.net/t/hidden-in-plain-calldata/5899
- https://collective.flashbots.net/t/calculus-running-on-fumes/5922
- https://collective.flashbots.net/t/greed-is-good-with-one-exception/5941
- https://collective.flashbots.net/t/blind-spots-of-a-blind-arb-bot/5971
- https://medium.com/block-magnates/building-an-arbitrage-bot-introduction-to-mev-bots-article-0-n-cb439da58651
- https://medium.com/block-magnates/building-an-arbitrage-bot-automated-market-makers-and-uniswap-article-1-n-2d208215d8c2
- https://medium.com/block-magnates/building-an-arbitrage-bot-efficient-reading-of-pool-prices-article-2-n-166c83c17a69
- https://medium.com/block-magnates/building-an-arbitrage-bot-finding-arbitrage-opportunities-article-3-n-1ea3c5e0b8ca
- https://medium.com/@solidquant/what-i-learned-from-a-month-of-intensive-mev-bot-study-38a4e357da0b
- https://medium.com/@solidquant/how-i-built-my-first-mev-arbitrage-bot-introducing-whack-a-mole-66d91657152e
- https://zith-eth.medium.com/beginners-guide-to-an-mev-bot-creating-an-arbitrage-bot-on-ethereum-mainnet-a70e9a4d53c7
- https://medium.com/@etdu/analyzing-an-mev-bots-arbitrage-on-ethereum-c6980cfd347
- https://medium.com/@suyashnyn1/building-a-multi-protocol-arbitrage-bot-c8af44f2bfb9
- https://drops.dagstuhl.de/entities/document/10.4230/LIPIcs.AFT.2026.24
- https://arxiv.org/abs/1904.05234
- https://arxiv.org/abs/2405.00138
- https://dash.harvard.edu/entities/publication/1862c401-77c2-411e-b7f2-be6d718c2190
- https://arxiv.org/abs/2310.12306
- https://docs.flashbots.net/flashbots-auction/quick-start
- https://docs.flashbots.net/flashbots-mev-share/searchers/getting-started
- https://docs.flashbots.net/flashbots-mev-share/searchers/understanding-bundles
- https://docs.flashbots.net/flashbots-mev-share/searchers/sending-bundles
- https://docs.flashbots.net/flashbots-mev-share/searchers/debugging

---

**یادآوری:** این سند معماری و فرایند مهندسی را پیشنهاد می‌دهد، نه بازده مالی یا سودآوری را تضمین می‌کند. هر تصمیم اجرایی باید با Replay، Differential Tests، Fork Tests و معیارهای پذیرش اندازه‌گیری شود.
