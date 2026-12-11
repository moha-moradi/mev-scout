# SKIMMING & LONG-TAIL MEV — Engineering Lessons for mev-scout

**نوع سند:** Research Findings & Engineering Recommendations  
**پروژه مقصد:** `mev-scout`  
**دامنه تحقیق:** Uniswap V2 Skimming، REVM، Long-tail MEV، Token Behavior، Historical Replay و Live Execution  
**وضعیت:** Research-derived recommendations — نیازمند اعتبارسنجی در کد و تست

---

# 1. هدف سند

هدف از بررسی پروژه‌های Skimming Bot این نبود که یک Skimming Bot مستقل به `mev-scout` اضافه کنیم.

هدف اصلی این بود که از تجربه توسعه‌دهندگان و پروژه‌هایی که با فرصت‌های واقعی MEV کار کرده‌اند، درس‌هایی برای ارتقای موتور عمومی MEV خودمان استخراج کنیم.

این تحقیقات چند موضوع مهم را روشن کردند:

1. کشف فرصت با اجرای موفق و سودآور فرصت تفاوت دارد.
2. داشتن اطلاعات بیشتر از Poolها به‌تنهایی مزیت رقابتی ایجاد نمی‌کند.
3. State reconstruction و simulation صحیح از تعداد Strategyها مهم‌تر است.
4. ERC20ها همیشه رفتار استاندارد ندارند.
5. هزینه واقعی اجرای معامله فقط Gas نیست.
6. اجرای تراکنش در موقعیت اشتباه در بلاک می‌تواند نتیجه شبیه‌سازی را کاملاً بی‌اعتبار کند.
7. سرعت Scanner باید در کنار freshness، accuracy و execution probability سنجیده شود.

بنابراین، پیشنهاد اصلی این سند ارتقای معماری موجود `mev-scout` است، نه اضافه کردن چند Strategy جدید به آن.

---

# 2. منابع بررسی‌شده و ارزش آن‌ها برای mev-scout

## 2.1 Repositoryها

| منبع | نقطه قوت اصلی | درس قابل انتقال | کاربرد در mev-scout |
|---|---|---|---|
| pawurb/uniswap-skimmer-mev | پیاده‌سازی Rust و تجربه واقعی MEV | فرصت‌های Long-tail و رفتار عملی رقیب‌ها | Strategy Research، Token Analysis |
| nicholashc/uniswap-skim-v2 | پوشش گسترده Factory و Pair | اهمیت کشف Poolهای ناشناخته | Explorer و Discovery |
| georgeroman/uniswap-skim-scanner | اسکن با Multicall | کاهش RPC overhead | Pool Scanner |
| nicholashc/uniswap-skim | هشدارهای اجرایی و Forwarder | ریسک اجرای مستقیم و Front-running | Execution Architecture |
| pawurb/mevlog-rs | ابزار Trace و تحلیل تراکنش | استفاده از Trace برای کشف رفتار واقعی | REVM Validation و Diagnostics |
| Uniswap/v2-core | مرجع اصلی قرارداد Pair | تفاوت Balance و Reserve | V2 State Model |
| Uniswap/v2-periphery | Router و مسیرهای اجرای Swap | تفاوت اجرای مستقیم و Router | Execution Cost |
| DeFiHackLabs | مجموعه PoCهای حملات واقعی | استخراج سناریوهای شکست | Regression Tests |

### نتیجه

هیچ‌کدام از این Repositoryها به‌تنهایی یک معماری کامل و Production-ready برای `mev-scout` ارائه نمی‌کنند.

بهترین راهبرد این است که:

- از pawurb الگوهای MEV و REVM را یاد بگیریم.
- از nicholashc روش‌های گسترده Discovery را بررسی کنیم.
- از georgeroman ایده‌های بهینه‌سازی اسکن را استخراج کنیم.
- از mevlog-rs برای Trace و Diagnostics الهام بگیریم.
- از Uniswap و DeFiHackLabs برای تعریف رفتار صحیح و سناریوهای شکست استفاده کنیم.

## 2.2 مقالات و تجربیات عملی

### A. How to Extract Long-tail MEV Profit from Uniswap

https://hotpath.rs/blog/uniswap-mev-profit

**مهم‌ترین منبع عملی این تحقیق**

نکات مهم:

- نویسنده بیش از 400 هزار Pool را در مجموعه‌ای از Factoryهای سازگار با Uniswap V2 بررسی کرده است.
- از `Sync` event برای کشف Pairها استفاده کرده است.
- برای اسکن گسترده از Aggregate Contract و batching استفاده کرده است.
- اسکن دسته‌ای بسیار سریع‌تر از فراخوانی ترتیبی RPC بوده است.
- فرصت‌های ناشی از Rebase Tokenها بررسی شده‌اند.
- فرصت‌های موجود در Mempool رقابتی بوده‌اند و بسیاری از آن‌ها قبل از اجرای نویسنده توسط رقبا برداشته شده‌اند.
- هزینه Bribe در بعضی موارد بخش بزرگی از سود ناخالص را مصرف کرده است.
- اختلاف هزینه اجرای Router و اجرای مستقیم Swap اهمیت زیادی داشته است.

**درس برای ما:**

تعداد Poolهای بیشتر، لزوماً به معنی سود بیشتر نیست. باید بتوانیم Poolهای مناسب را سریع‌تر، دقیق‌تر و با هزینه پایین‌تر تحلیل کنیم.

### B. How to Discover Long-tail MEV Strategies using REVM

https://hotpath.rs/blog/long-tail-mev-revm

نکات مهم:

- REVM برای بررسی تراکنش‌ها و بازسازی رفتار EVM استفاده شده است.
- اجرای تراکنش‌های قبلی بلاک برای رسیدن به State صحیح اهمیت دارد.
- Trace به کشف Coinbase Bribe و رفتار واقعی تراکنش کمک می‌کند.
- Cache می‌تواند هزینه تکرار State Fetch را کاهش دهد.
- RPC Trace برای تحلیل موردی و REVM برای اجرای سناریوهای فرضی کاربردهای متفاوت دارند.

**درس برای ما:**

Historical Replay نباید فقط یک ابزار Backtest باشد. باید به ابزار اصلی کشف، بازسازی و اعتبارسنجی رفتار واقعی تراکنش‌ها تبدیل شود.

### C. How to Sync and Skim in Uniswap

https://medium.com/coinmonks/how-to-sync-and-skim-in-uniswap-b536c921e66e

درس اصلی: باید تفاوت عملیاتی `skim()` و `sync()` و اثر آن‌ها روی State استخر به‌درستی مدل شود.

### D. Uniswap V2 Troubleshooting

https://developers.uniswap.org/docs/protocols/v2/guides/troubleshooting

درس اصلی: رفتار Fee-on-transfer، Rebase، خطاهای Swap و محدودیت‌های قرارداد باید در Simulation لحاظ شوند.

---

# 3. مهم‌ترین درس معماری: State را از Event استنباط نکنیم

یکی از مهم‌ترین نکاتی که از بررسی Skimming به دست می‌آید، تفاوت بین دو مفهوم است:

- Event-based state
- Actual execution state

در Uniswap V2، Pair دو Reserve داخلی دارد، اما موجودی واقعی توکن‌ها در قرارداد ERC20 نگهداری می‌شود.

بنابراین:

`reserve0 != necessarily balanceOf(token0, pair)`

و:

`reserve1 != necessarily balanceOf(token1, pair)`

اختلاف ممکن است به دلایل مختلف ایجاد شود:

- Donation مستقیم به Pair
- Positive Rebase
- Reflection
- رفتار غیرمعمول Token
- تراکنش‌هایی که Balance را تغییر داده‌اند، بدون اینکه Sync جدیدی اتفاق افتاده باشد.

## پیشنهاد برای mev-scout

در مدل State نباید فقط Reserve را نگهداری کنیم.

برای Uniswap V2 باید دو مفهوم مستقل داشته باشیم:

| داده | معنی | منبع |
|---|---|---|
| Reserve0/Reserve1 | مقدار ثبت‌شده در Pair | `getReserves()` یا Sync |
| Balance0/Balance1 | موجودی واقعی توکن در Pair | `balanceOf(pair)` |
| Block Hash | هویت State | Block Header |
| Token Code Hash | هویت نسخه قرارداد توکن | `eth_getCode` و Hash |
| Last Sync Block | آخرین تغییر Reserve | Sync event |
| Last Verified Block | آخرین بررسی مستقیم Balance | RPC/REVM |

### پیشنهاد معماری

یک لایه مستقل برای مشاهده و مقایسه State واقعی ایجاد شود:

`Pool State → Actual Balance Verification → Reserve Mismatch Detection`

این قابلیت نباید به Skimming محدود باشد. می‌تواند در تحلیل سایر Strategyها نیز مفید باشد.

---

# 4. درس دوم: Event-driven Discovery در کنار State-driven Verification

از پروژه‌های Skimming فهمیدیم که اسکن کامل و دائمی همه Pairها همیشه اقتصادی نیست.

یک راهکار بهتر، ترکیب دو روش است.

## لایه اول: Event-driven Monitoring

Eventهای مهم را مانیتور کنیم:

- Sync
- Swap
- Mint
- Burn
- Transfer
- Rebase/Oracle Update در توکن‌های شناخته‌شده
- Factory Pool Creation

هدف: پیدا کردن Poolهایی که احتمال تغییر وضعیت آن‌ها وجود دارد.

## لایه دوم: State-driven Verification

بعد از Trigger، State واقعی Pool را بررسی کنیم.

برای مثال:

1. یک Rebase اتفاق می‌افتد.
2. Poolهای مرتبط با Token پیدا می‌شوند.
3. Actual Balance خوانده می‌شود.
4. Reserve با Balance مقایسه می‌شود.
5. Opportunity Candidate ایجاد می‌شود.
6. Simulation اجرا می‌شود.

### پیشنهاد برای mev-scout

این الگو می‌تواند به یک Event Trigger Framework عمومی تبدیل شود.

| Trigger | Strategyهای احتمالی |
|---|---|
| Swap | Arbitrage، Backrun |
| Sync | Reserve Mismatch |
| Mint/Burn | JIT، Liquidity Changes |
| Rebase | Skimming، Repricing |
| Large Transfer | Donation، Imbalance |
| Oracle Update | Price Dislocation |
| Pool Creation | Launch Arbitrage |

نکته: هر Trigger فقط یک سرنخ است، نه اثبات وجود فرصت.

---

# 5. درس سوم: Token Behavior باید یک ماژول مستقل باشد

یکی از بزرگ‌ترین اشتباهات در طراحی MEV Bot این است که فرض کنیم همه ERC20ها رفتار استاندارد دارند.

گزارش‌های QTN، GAIN، SBR و DFS نشان می‌دهند که رفتار `balanceOf` و `transfer` ممکن است از انتظار ما متفاوت باشد.

## دسته‌بندی پیشنهادی Tokenها

| نوع Token | رفتار | ریسک |
|---|---|---|
| Standard ERC20 | انتقال معمولی | پایین‌تر |
| Fee-on-transfer | کسر بخشی از انتقال | متوسط |
| Rebasing | تغییر Balance بدون انتقال معمولی | بالا |
| Reflection | تغییر موجودی براساس فعالیت شبکه | بالا |
| Dynamic balanceOf | موجودی وابسته به شرایط یا مسیر اجرا | بسیار بالا |
| Self-transfer-sensitive | رفتار متفاوت در انتقال به خود | بسیار بالا |
| Zero-transfer-sensitive | رفتار غیرعادی در انتقال صفر | بسیار بالا |
| Callback/Reentrant | اجرای منطق خارجی حین انتقال | بسیار بالا |
| Pausable/Blacklist | محدودیت انتقال | بالا |
| Unknown | رفتار نامعلوم | نامشخص |

## پیشنهاد معماری

ماژولی با مسئولیت مشخص:

`TokenBehaviorAnalyzer`

وظایف:

1. استخراج Token Code Hash
2. بررسی Proxy و Implementation
3. شناسایی الگوهای Fee-on-transfer
4. شناسایی Rebase و Reflection
5. بررسی رفتار Zero Transfer
6. بررسی Self Transfer
7. بررسی رفتار `balanceOf`
8. نگهداری سابقه رفتار مشاهده‌شده
9. ارائه Risk Score به Simulation و Execution Gate

### اصل مهم

Token Classifier نباید مجوز اجرای معامله صادر کند.

Classifier فقط باید مشخص کند:

- چه سطحی از Simulation لازم است؟
- چه ریسک‌هایی وجود دارد؟
- آیا باید Token از مسیر سریع کنار گذاشته شود؟
- آیا اجرای Full EVM اجباری است؟

تصمیم نهایی باید بر اساس Simulation و Risk Policy گرفته شود.

---

# 6. درس چهارم: Quote با Simulation واقعی تفاوت دارد

یکی از مهم‌ترین پیشنهادهای معماری برای `mev-scout`، تفکیک سطح‌های مختلف اعتبار Simulation است.

## سه سطح پیشنهادی

| سطح | روش | سرعت | اعتبار |
|---|---|---|---|
| L1 | Mathematical Quote | بسیار بالا | تخمینی |
| L2 | Full REVM Execution | پایین‌تر | بسیار بالا، مشروط به State و Environment صحیح |
| L3 | RPC Trace / Anvil | وابسته به محیط | ابزار اعتبارسنجی مستقل |

### L1: Fast Quote

برای غربال سریع تعداد زیادی مسیر استفاده شود.

در این سطح:

- Reserve و Pool Math
- Fee
- Slippage
- Transfer Tax تخمینی
- Liquidity Constraints

بررسی شوند.

### L2: REVM

برای فرصت‌های منتخب:

- اجرای واقعی قراردادها
- بررسی `transfer`
- بررسی `balanceOf`
- بررسی Router
- بررسی Flash Loan Callback
- محاسبه Gas
- بررسی Revert
- محاسبه State Delta

### L3: Differential Validation

نتایج REVM با اجرای مستقل یا Trace مقایسه شوند.

هدف:

- پیدا کردن خطاهای مدل‌سازی
- تشخیص اختلاف State
- اعتبارسنجی Gas
- تشخیص رفتار غیرمنتظره قراردادها

## پیشنهاد مهم

در گزارش هر Opportunity یک Simulation Evidence Level ثبت شود.

مثلاً:

- `QUOTE_ONLY`
- `REVM_EXECUTED`
- `REVM_EXECUTED_WITH_EXACT_POSITION`
- `RPC_TRACE_VERIFIED`
- `DIFFERENTIAL_VALIDATED`

نباید فرصت Quote-only را به‌عنوان فرصت تأییدشده گزارش کنیم.

---

# 7. درس پنجم: Transaction Ordering بسیار مهم است

از مقاله REVM و تجربه Historical Replay یک نکته اساسی به دست می‌آید:

شبیه‌سازی تراکنش روی State ابتدای بلاک لزوماً نتیجه صحیحی برای اجرای آن در انتهای بلاک نمی‌دهد.

مثلاً:

`Block N`

- Tx 0: Swap
- Tx 1: Donation
- Tx 2: Arbitrage Candidate
- Tx 3: Sync

Candidate باید روی State حاصل از Txهای قبلی اجرا شود.

بنابراین:

`StateBeforeCandidate = Apply(Tx0, Tx1, ... TxCandidate-1)`

نه اینکه همیشه:

`StateBeforeCandidate = StateAtBlockStart`

## پیشنهاد برای mev-scout

در Simulator سه موقعیت باید مشخص باشد:

1. Block-start simulation
2. Transaction-index simulation
3. Next-block / Pending inclusion simulation

هر نتیجه باید دقیقاً مشخص کند در کدام State و با چه فرضی اجرا شده است.

برای Bundle نیز تراکنش‌ها باید ترتیبی اجرا شوند و State هر تراکنش ورودی تراکنش بعدی باشد.

---

# 8. درس ششم: Net PnL باید تمام هزینه‌های واقعی را پوشش دهد

مقاله Pawel نشان می‌دهد که ممکن است یک فرصت از نظر Gross Profit جذاب باشد، ولی هزینه Bribe بخش بزرگی از سود را مصرف کند.

بنابراین:

`Net Profit != Gross Profit - Gas`

مدل پیشنهادی:

`NetPnL = GrossRevenue - GasCost - BuilderPayment - FlashLoanFee - ProtocolFees - TransferTaxes - OtherExecutionCosts`

اما حتی این مقدار هم برای تصمیم اجرای واقعی کافی نیست.

باید Execution Probability و Inclusion Probability را نیز لحاظ کنیم.

`ExpectedPnL = P(Inclusion) × ExpectedNetPnL - FailureRiskCost`

این مدل باید احتمال موارد زیر را در نظر بگیرد:

- عدم ورود تراکنش به بلاک
- Front-running
- State تغییرکرده
- Revert
- افزایش هزینه Gas
- تغییر Base Fee
- رقابت بر سر همان فرصت

## پیشنهاد

Profitability Engine باید سه مقدار مستقل ارائه کند:

1. Gross PnL
2. Conditional Net PnL (در صورت اجرای موفق)
3. Expected PnL (با لحاظ ریسک اجرا و Inclusion)

---

# 9. درس هفتم: Gas Optimization باید در سطح مسیر اجرا انجام شود

در مقاله Pawel یک نکته جالب وجود داشت: اجرای مستقیم Pair می‌توانست نسبت به استفاده از Router هزینه کمتری داشته باشد.

این یعنی انتخاب مسیر اجرای تراکنش اهمیت زیادی دارد.

## پیشنهاد برای Execution Planner

برای هر Opportunity چند Plan مقایسه شود:

| Plan | ویژگی |
|---|---|
| Direct Pair Call | هزینه کمتر، مسئولیت بیشتر |
| Router Execution | سادگی بیشتر، احتمالاً Gas بیشتر |
| Aggregator | پوشش مسیرهای بیشتر، سربار اضافی |
| Custom Executor | امکان کنترل و Atomicity |
| Flash Loan Executor | نیازمند مدیریت Callback و Repayment |

مقایسه باید بر اساس اجرای واقعی REVM باشد، نه صرفاً تخمین دستی Gas.

---

# 10. درس هشتم: Cache باید State-aware و Reorg-safe باشد

Cache در سیستم MEV فقط برای افزایش سرعت نیست. Cache اشتباه می‌تواند نتیجه Simulation را نادرست کند.

هر State Snapshot باید به هویت مشخصی متصل باشد.

حداقل اطلاعات:

- Chain ID
- Block Number
- Block Hash
- Parent Hash
- Pool ID
- Pool State Version
- Token Code Hash
- Snapshot Timestamp
- Source/Provenance

### پیشنهاد

Cache identity فقط بر اساس Block Number نباشد.

در صورت Reorg:

- Snapshotهای بلاک غیر Canonical باید invalidate شوند.
- Derived Quoteها باید دوباره محاسبه شوند.
- Candidateهای وابسته به State قدیمی باید منقضی شوند.
- Simulationهایی که روی State نامعتبر اجرا شده‌اند باید از نتایج معتبر جدا شوند.

---

# 11. درس نهم: Pool Discovery باید Coverage و Freshness را اندازه بگیرد

پروژه nicholashc از نظر پوشش Factory و Pair یک درس مهم داشت.

فقط تعداد Poolهای شناخته‌شده کافی نیست.

باید بدانیم:

- چند Factory شناسایی شده؟
- چند Factory هنوز ناشناخته‌اند؟
- چند Pool با موفقیت Hydrate شده‌اند؟
- چند Pool State آن‌ها stale است؟
- چند Pool دارای Pool ID خاص هستند؟
- چند Pool چندتوکنی‌اند؟
- چند Pool به‌دلیل خطای RPC از دست رفته‌اند؟

### پیشنهاد Metrics

| Metric | معنی |
|---|---|
| Factory Coverage | پوشش Factoryها |
| Pool Coverage | تعداد Poolهای کشف‌شده |
| Hydration Success Rate | درصد Poolهای قابل بارگذاری |
| State Freshness | تازگی State |
| Discovery Lag | فاصله زمانی کشف تا ثبت |
| RPC Failure Rate | نرخ شکست درخواست‌ها |
| Unknown Protocol Rate | سهم Poolهای ناشناخته |

### نکته

خطای RPC نباید به‌صورت نتیجه موفق با تعداد صفر Pool ثبت شود.

باید بین این حالات تفاوت وجود داشته باشد:

- واقعاً هیچ Pool جدیدی وجود ندارد.
- RPC شکست خورده است.
- بازه ناقص دریافت شده است.
- درخواست به سقف Provider خورده است.
- Scanner هنوز به انتهای بازه نرسیده است.

---

# 12. درس دهم: اسکن کامل و اسکن هوشمند باید هم‌زمان وجود داشته باشند

برای پوشش گسترده Poolها، اسکن همه Pairها ضروری است؛ اما برای پردازش سریع Live باید از Trigger و Dirty Set استفاده کرد.

الگوی پیشنهادی:

`Full Discovery → Pool Registry → Event Monitoring → Dirty Pool Set → Targeted Detection`

در این معماری:

- Full Discovery برای پوشش شبکه است.
- Event Monitoring برای تشخیص تغییر است.
- Dirty Set برای محدودکردن محاسبات است.
- Targeted Detection برای کاهش latency است.

این الگو با معماری Dirty Pool و Incremental Detection موجود در `mev-scout` هم‌راستا است و باید تقویت شود، نه اینکه یک سیستم موازی غیرضروری ساخته شود.

---

# 13. درس یازدهم: Skimming باید یک Strategy مستقل باشد، اما موتور مشترک داشته باشد

نباید کل منطق Skimming را داخل موتور Arbitrage یا Pool Scanner قرار دهیم.

پیشنهاد:

`Strategy Engine`
- Arbitrage
- Backrun
- JIT
- Skimming
- Liquidation (Future)
- Launch Arbitrage

همه از زیرساخت مشترک استفاده کنند:

- Pool Registry
- Token Behavior Analyzer
- State Snapshot
- Quote Engine
- REVM
- Profitability Engine
- Execution Planner

## جریان پیشنهادی Skimming

`Pool Discovery`
↓
`V2 Pool Identification`
↓
`Reserve & Balance Comparison`
↓
`Token Risk Analysis`
↓
`Opportunity Candidate`
↓
`REVM Simulation`
↓
`Profitability Analysis`
↓
`Execution Plan`

این Strategy یک نمونه بسیار خوب برای آزمایش کیفیت زیرساخت عمومی ما است.

---

# 14. درس دوازدهم: Exploitها باید به Regression Test تبدیل شوند

گزارش‌های QTN، GAIN، SBR و DFS فقط منابع امنیتی نیستند.

این‌ها می‌توانند مجموعه‌ای از تست‌های واقعی برای Simulator ما باشند.

| Case | رفتار مورد آزمایش | درس |
|---|---|---|
| QTN | Reflection و تغییر موجودی | Balance مدل‌شده کافی نیست |
| GAIN | Path-dependent balanceOf | اجرای واقعی EVM مهم است |
| SBR | Transfer accounting bug | Transfer را ساده‌سازی نکن |
| DFS | Self-transfer accounting gap | رفتار انتقال به خود را تست کن |
| UN | Fee-on-swap-out | Tax باید در Quote و Execution لحاظ شود |
| DIP | Fee-on-transfer و reserve collapse | سناریوهای ترکیبی لازم‌اند |

برای هر PoC باید یک Test Fixture بسازیم که بتواند در CI اجرا شود.

هدف، اجرای حمله روی شبکه واقعی نیست؛ هدف بازسازی کنترل‌شده رفتار قرارداد و اطمینان از تشخیص درست Simulator است.

---

# 15. معماری پیشنهادی نهایی برای mev-scout

معماری زیر یک جهت‌گیری پیشنهادی است، نه الزام به ایجاد تمام ماژول‌ها از ابتدا.

```text
                    ┌─────────────────────┐
                    │    Pool Discovery   │
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │    Pool Registry    │
                    └──────────┬──────────┘
                               │
               ┌───────────────┴────────────────┐
               │                                │
      ┌────────▼─────────┐            ┌─────────▼────────┐
      │ Historical Replay│            │    Live Engine   │
      └────────┬─────────┘            └─────────┬────────┘
               │                                │
               └───────────────┬────────────────┘
                               │
                    ┌──────────▼──────────┐
                    │ Shared State Model  │
                    └──────────┬──────────┘
                               │
          ┌────────────────────┼────────────────────┐
          │                    │                    │
  ┌───────▼────────┐  ┌────────▼────────┐  ┌────────▼────────┐
  │ Token Analyzer │  │ Quote / Routing │  │ Trigger Engine  │
  └───────┬────────┘  └────────┬────────┘  └────────┬────────┘
          │                    │                    │
          └────────────────────┼────────────────────┘
                               │
                    ┌──────────▼──────────┐
                    │ Opportunity Engine  │
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │    REVM Simulator   │
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │ Profitability Engine│
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │   Execution Planner │
                    └──────────┬──────────┘
                               │
                    ┌──────────▼──────────┐
                    │  Risk / Admission   │
                    └─────────────────────┘
```

اصل معماری:

Historical Replay و Live باید از State Model و Simulation Core مشترک استفاده کنند، اما Lifecycle و زمان‌بندی اجرای آن‌ها متفاوت بماند.

---

# 16. اولویت‌بندی پیشنهادها

| اولویت | پیشنهاد | دلیل |
|---|---|---|
| P0 | تضمین صحت State Reconstruction | پایه تمام نتایج |
| P0 | Reorg-safe Cache | جلوگیری از Simulation روی State اشتباه |
| P0 | Transaction-order-aware Simulation | صحت Historical و Pending |
| P0 | Net PnL واقعی | جلوگیری از فرصت‌های زیان‌ده |
| P1 | Token Behavior Analyzer | پشتیبانی از Tokenهای غیرمعمول |
| P1 | Simulation Evidence Levels | شفافیت در اعتبار نتایج |
| P1 | REVM Differential Tests | کشف اختلاف مدل و EVM |
| P1 | Event-driven Trigger Framework | کاهش Live Latency |
| P1 | Gas Calibration | تخمین بهتر هزینه واقعی |
| P2 | Skimming Strategy | گسترش Strategy Coverage |
| P2 | Competition-aware Execution | تخمین بهتر شانس Inclusion |
| P2 | Extended Factory Discovery | افزایش پوشش شبکه |

---

# 17. Roadmap پیشنهادی

## Phase 1 — Correctness Foundation

- ممیزی Replay
- ممیزی Cache و Reorg
- بررسی Block Context
- بررسی Transaction Ordering
- تست sequential bundle
- بررسی PnL reconciliation

**معیار خروج:** نتایج Replay و Simulation در مجموعه تست‌های مرجع قابل بازتولید باشند.

## Phase 2 — Simulation Reliability

- تعریف Evidence Level
- ثبت State Provenance
- Differential Testing
- Token Behavior Test Fixtures
- Gas Calibration
- ثبت State Delta

**معیار خروج:** اختلاف‌های Quote و REVM قابل اندازه‌گیری و دسته‌بندی باشند.

## Phase 3 — Live Engine Reliability

- Trigger Framework
- State Freshness
- Quote Expiration
- Candidate Deduplication
- RPC Budgeting
- Reorg Recovery

**معیار خروج:** Live بدون اتکا به State منقضی یا غیر Canonical بتواند فرصت‌ها را پردازش کند.

## Phase 4 — Strategy Expansion

- Skimming
- Rebase-triggered Arbitrage
- Additional Long-tail Strategies
- Competition-aware Profitability

**معیار خروج:** Strategy جدید از همان مسیر مشترک Detection → Simulation → Profitability عبور کند.

---

# 18. شاخص‌های موفقیت

برای ارزیابی ارتقاها، صرفاً تعداد Opportunityها را معیار نگذاریم.

| حوزه | Metric |
|---|---|
| Discovery | Pool Coverage |
| Discovery | New Pool Detection Lag |
| Replay | Receipt Verification Rate |
| Replay | State Reconstruction Failure Rate |
| Simulator | REVM Revert Rate |
| Simulator | Quote vs REVM Deviation |
| Simulator | RPC/Anvil Differential Mismatch |
| Live | Detection-to-Simulation Latency |
| Live | p50/p95/p99 Processing Latency |
| Live | Stale Candidate Rate |
| Execution | Expected Net PnL |
| Execution | Realized Net PnL |
| Execution | Inclusion Rate |
| Execution | Revert Rate |

هر Benchmark باید روی Block Range مشخص، Chain مشخص، Pool Set مشخص و نسخه کد مشخص اجرا شود.

---

# 19. جمع‌بندی نهایی

مهم‌ترین چیزی که از این تحقیقات یاد گرفتیم این است:

**مزیت یک MEV Searcher فقط در دیدن فرصت‌های بیشتر نیست؛ در درست فهمیدن State، درست پیش‌بینی کردن اجرای تراکنش و تبدیل فرصت به سود خالص واقعی است.**

برای `mev-scout` پیشنهاد می‌کنم:

1. ابتدا صحت و قابلیت اعتماد REVM و Historical Replay را تقویت کنیم.
2. Live Engine را به State Model و Simulation Core مشترک متصل نگه داریم.
3. Token Behavior و Actual Balance Verification را به قابلیت‌های عمومی زیرساخت تبدیل کنیم.
4. Profitability Engine را از Gas تخمینی به مدل کامل هزینه و ریسک ارتقا دهیم.
5. Skimming را به‌عنوان Strategy و Benchmark جدید به سیستم اضافه کنیم، نه یک Bot مستقل.

اگر این پنج مسیر درست اجرا شوند، نتیجه فقط یک Skimming Bot بهتر نخواهد بود؛ بلکه زیرساختی قابل‌اعتمادتر برای Arbitrage، Backrun، JIT و Strategyهای آینده خواهیم داشت.

---

# منابع اصلی

## Repositories

- https://github.com/pawurb/uniswap-skimmer-mev
- https://github.com/nicholashc/uniswap-skim-v2
- https://github.com/georgeroman/uniswap-skim-scanner
- https://github.com/nicholashc/uniswap-skim
- https://github.com/pawurb/mevlog-rs
- https://github.com/Uniswap/v2-core
- https://github.com/Uniswap/v2-periphery
- https://github.com/SunWeb3Sec/DeFiHackLabs

## Articles

- https://hotpath.rs/blog/uniswap-mev-profit
- https://hotpath.rs/blog/long-tail-mev-revm
- https://medium.com/coinmonks/how-to-sync-and-skim-in-uniswap-b536c921e66e
- https://developers.uniswap.org/docs/protocols/v2/guides/troubleshooting
- https://ethereum.org/developers/tutorials/uniswap-v2-annotated-code/

## Exploit Research

- https://crypto.training/hacks/2023-01-qtn/
- https://crypto.training/hacks/2024-02-gain/
- https://crypto.training/hacks/2025-03-sbrtoken/
- https://crypto.training/hacks/2022-12-dfs/
- https://crypto.training/hacks/2023-06-un/
- https://crypto.training/hacks/2026-06-dip/

## Destination Repository

- https://github.com/moha-moradi/mev-scout

**End of Document**