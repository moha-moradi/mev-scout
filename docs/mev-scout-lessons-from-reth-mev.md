# درس‌ها و توصیه‌های مهندسی برای mev-scout
## استخراج الگوهای قابل استفاده از پروژه reth-mev

**نوع سند:** Engineering Learning Note / Architecture Decision Input  
**نسخه:** 1.0  
**تاریخ:** ۹ دسامبر ۲۰۲۶  
**مخاطب:** توسعه‌دهندگان و طراحان معماری `mev-scout`  
**مبنای تحلیل:** بررسی قبلی مخزن `reth-mev` و تطبیق نکات آن با اهداف و ریسک‌های شناخته‌شده `mev-scout`

---

## خلاصه اجرایی

`reth-mev` را نباید به‌عنوان یک MEV Bot کامل یا جایگزین `mev-scout` در نظر گرفت. ارزش اصلی آن در الگوی **Simulation و Search نزدیک به دیتابیس نود** است: درخواست مسیر از بیرون دریافت می‌شود، State از نود محلی خوانده می‌شود، اجرای EVM با REVM انجام می‌گیرد و موتور جست‌وجو مقدار مناسب سرمایه را پیدا می‌کند.

درس اصلی برای `mev-scout` این است که **Explorer، Live، Route Generation، Simulation، Optimization و Transaction Submission باید مرزهای روشن و قرارداد داده پایدار داشته باشند**. `reth-mev` می‌تواند مرجع طراحی یا Backend آزمایشی Simulation باشد؛ اما مهاجرت کامل به Fork آن، بدون Benchmark و اثبات سازگاری زنجیره، توصیه نمی‌شود.

**تصمیم پیشنهادی:** معماری فعلی `mev-scout` حفظ شود؛ الگوهای مفید `reth-mev` به‌صورت مستقل و مرحله‌ای اقتباس شوند. ابتدا کیفیت هویت Pool و صحت داده Explorer تثبیت شود، سپس Simulation parity و Search benchmark اجرا شود، و تنها در صورت اثبات برتری، Backend مبتنی بر Reth بررسی شود.

### پنج درس با بیشترین ارزش

1. **State بلاک و محیط EVM دو مفهوم مستقل‌اند.** باید بتوانیم State را از بلاک مشخصی بخوانیم ولی `block.number`، `timestamp` و `basefee` مشاهده‌شده توسط قرارداد را جداگانه تنظیم کنیم.
2. **هر شبیه‌سازی باید از Snapshot ایزوله و قابل تکرار شروع شود.** تغییرات یک Route یا یک مقدار آزمایشی نباید وارد ارزیابی بعدی شود.
3. **Search را از EVM Execution جدا کنیم.** الگوریتم Binary، Ternary، Golden یا Grid باید بدون تغییر موتور اجرای EVM قابل تعویض و Benchmark باشد.
4. **به خروجی Simulation به‌عنوان سود خالص اعتماد نکنیم.** Gas، Tip/Builder Payment، Flash Fee و سایر هزینه‌ها باید در یک Net PnL Engine مستقل و بدون دوباره‌شماری محاسبه شوند.
5. **پیش از بهینه‌سازی سرعت، صحت هویت Pool و State را تضمین کنیم.** Pool address به‌تنهایی برای شناسایی همه انواع Pool کافی نیست؛ مخصوصاً در V4 و Balancer که Pool ID یا کلیدهای چندبخشی اهمیت دارند.

---

## ۱. دامنه و سطح اطمینان این سند

این سند، درس‌های معماری و پیشنهادهای مهندسی را از بررسی قبلی `reth-mev` برای `mev-scout` استخراج می‌کند؛ هدف آن ارائه گزارش خط‌به‌خط از تمام فایل‌های دو مخزن نیست.

- **مشاهده‌شده در بررسی قبلی:** وجود Namespace اختصاصی MEV RPC، انواع درخواست برای Route/Hop، قابلیت‌های Search، استفاده از REVM و State محلی، کنترل Deadline، Simulation تراکنش‌های قربانی، Access List و محاسبه Base Fee.
- **درس معماری:** تفسیر این قابلیت‌ها و توضیح اینکه چه الگوهایی برای `mev-scout` ارزشمند هستند.
- **نیازمند اعتبارسنجی پیش از پیاده‌سازی:** جزئیات دقیق رفتار همه مسیرهای کد، جزئیات قراردادهای `adaptive-mev-router`، سازگاری با نسخه‌های جدید Reth، و عملکرد واقعی روی زنجیره‌های هدف.

هرجا سند از «باید» استفاده می‌کند، منظور توصیه معماری برای `mev-scout` است، نه ادعای اینکه `reth-mev` دقیقاً همان رفتار را پیاده کرده است.

---

## ۲. جایگاه reth-mev در معماری و چیزی که باید از آن یاد بگیریم

الگوی کلی پروژه مورد بررسی را می‌توان چنین خلاصه کرد:

```text
MEV Bot / Client بیرونی
  ├─ Pool Discovery
  ├─ Route Generation
  ├─ Live / Mempool Monitoring
  └─ Candidate Route Requests
          │ JSON-RPC
          ▼
reth-mev داخل Node
  ├─ MEV RPC Handler
  ├─ Search / Optimizer
  ├─ REVM Simulation
  └─ Reth Provider + MDBX State
          │
          ▼
نتیجه شبیه‌سازی، مقدار پیشنهادی، Diagnostics و Calldata
          │
          ▼
Transaction Builder / Sender بیرونی
```

**نتیجه:** پروژه مورد بررسی Pool Discovery، ساخت Route و ارسال نهایی تراکنش را جایگزین نمی‌کند. این تفکیک برای `mev-scout` مطلوب است؛ چون Explorer باید منبع کشف و رتبه‌بندی Pool باشد و Live باید مصرف‌کننده داده به‌روز و تولیدکننده Candidate باقی بماند.

### معماری هدف پیشنهادی برای mev-scout

```text
Explorer ─────┐
              ├─> Candidate / Route Generator
Live ─────────┘               │
                              ▼
                    Simulation Backend API
                     ├─ Existing REVM Backend
                     └─ Optional Reth Backend
                              │
                              ▼
                       Search / Optimizer
                              │
                              ▼
                       Net PnL + Risk Gate
                              │
                              ▼
                    Transaction / Bundle Builder
                              │
                              ▼
                         Submission
```

**قاعده معماری:** Explorer نباید به موتور Search وابسته شود؛ Live نباید منطق محاسبه سود را دوباره پیاده‌سازی کند؛ و Backend شبیه‌سازی نباید مالک Pool Discovery یا تصمیم ارسال باشد.

---

## ۳. درس اول: جداسازی State Snapshot از Block Environment

یکی از مفیدترین الگوهای `reth-mev` تفکیک State مورد استفاده برای خواندن Storage از محیط بلاکی است که قرارداد هنگام اجرای EVM مشاهده می‌کند.

| مفهوم | معنی | کاربرد در mev-scout |
|---|---|---|
| `state_block` | بلاکی که State حساب‌ها و Storage از آن خوانده می‌شود | تعیین Snapshot دقیق استخرها و قراردادها |
| `block_number` | شماره بلاکی که EVM مشاهده می‌کند | شبیه‌سازی شرایط بلاک هدف |
| `timestamp` | زمان مشاهده‌شده در EVM | بررسی منطق زمانی و انقضا |
| `base_fee` | Base Fee مشاهده‌شده در EVM | تخمین شرایط بلاک بعدی |
| `coinbase/beneficiary` | آدرس دریافت‌کننده پاداش بلاک | شبیه‌سازی منطق وابسته به coinbase، در صورت نیاز |

### توصیه اجرایی

یک ساختار مستقل مانند `BlockEnv` تعریف شود و در کنار آن `StateSnapshotId` نگهداری شود. این دو نباید در یک فیلد مبهم یا صرفاً یک `block_number` ادغام شوند.

هر نتیجه Simulation باید حداقل این مشخصات را داشته باشد:

- chain ID؛
- state block number و block hash؛
- EVM block number، timestamp و base fee؛
- شناسه نسخه تنظیمات یا محیط اجرا؛
- شناسه نسخه قرارداد/Dispatcher در صورت استفاده.

**چرا Block Hash هم لازم است؟** شماره بلاک به‌تنهایی برای تشخیص اختلاف Snapshot یا Reorg کافی نیست. برای Replay و مقایسه نتایج باید Hash بلاک مبنا نیز ثبت شود.

**محدودیت:** `nextBaseFee` با فرض قواعد EIP-1559 در همه زنجیره‌های EVM قابل تعمیم نیست. Base Fee و سایر قواعد محیطی باید Chain Adapter داشته باشند؛ به‌خصوص چون برنامه `mev-scout` فقط به Ethereum محدود نیست.

---

## ۴. درس دوم: Snapshot ایزوله و Simulation قطعی

الگوی استفاده از State محلی نود به‌همراه Cache/Overlay مستقل، برای هر Candidate ارزش زیادی دارد. هر Route یا هر مقدار آزمایشی باید از وضعیت مرجع یکسان شروع شود.

### قرارداد رفتاری پیشنهادی

1. یک Snapshot مشخص و immutable برای Simulation انتخاب شود.
2. برای هر Candidate یا هر آزمایش، Overlay/Cache مستقل ساخته شود.
3. اجرای یک Route فقط در همان Overlay تغییر ایجاد کند.
4. پس از پایان آزمایش، Overlay دور انداخته شود؛ مگر اینکه هدف Replay ترتیبی چند تراکنش باشد.
5. Replay ترتیبی باید صریحاً State را در یک Session جدید جلو ببرد.

### دو نوع اجرای متفاوت را قاطی نکنیم

| سناریو | رفتار صحیح مورد انتظار |
|---|---|
| جست‌وجوی مقدار ورودی Arbitrage | هر مقدار آزمایشی از State پایه یکسان شروع شود |
| Replay چند تراکنش Pending | تراکنش‌ها به ترتیب موردنظر روی یک Overlay اعمال شوند |
| Backrun | ابتدا Victimها Replay شوند؛ سپس Search روی State بعد از آن‌ها انجام شود |
| Sandwich یا چندمرحله‌ای | تغییرات مراحل داخل یک سناریو حفظ شود، اما هر پارامتر آزمایشی از سناریوی تازه شروع کند |

### معیار صحت

برای ورودی و Snapshot یکسان، خروجی باید تکرارپذیر باشد: مقدار هر Hop، وضعیت Revert، Gas Used و تغییرات State مورد انتظار. تفاوت نتیجه باید با علت قابل ثبت مانند Block Environment، ترتیب تراکنش، یا نسخه Bytecode توضیح‌پذیر باشد.

---

## ۵. درس سوم: هویت Pool باید فراتر از Address باشد

این درس هم از مدل داده چندپروتکلی `reth-mev` و هم از ریسک شناخته‌شده فعلی `mev-scout` اهمیت می‌گیرد. مدل Address-only می‌تواند هویت Poolهای V4 و Balancer را ناقص کند.

### مدل پیشنهادی Pool Identity

به‌جای کلید یکتا بر مبنای آدرس تنها، هویت Pool باید یک شناسه Tagged و پروتکل‌محور باشد:

```rust
// طرح مفهومی؛ کد نهایی باید با crateها و مدل‌های فعلی mev-scout هماهنگ شود.
enum PoolIdentity {
    AddressPool {
        chain_id: u64,
        dex: DexKind,
        address: Address,
    },
    V4Pool {
        chain_id: u64,
        manager: Address,
        pool_id: B256,
    },
    BalancerPool {
        chain_id: u64,
        vault: Address,
        pool_id: B256,
    },
}
```

### توصیه‌ها

- از `u8` آزاد برای نوع DEX در Core Domain پرهیز شود؛ Enum تایپ‌شده و Serialization پایدار تعریف شود.
- `chain_id` بخشی از هویت باشد؛ آدرس یکسان روی دو شبکه به معنی یک Pool نیست.
- Pool ID، Manager/Vault و Address در پروتکل‌های مربوط جدا نگهداری شوند.
- Token ordering، جهت Swap، fee tier، tick spacing و hook configuration در Adapter اعتبارسنجی شوند.
- مدل دیتابیس و Indexها بر اساس `PoolIdentity` بازبینی شوند.
- مهاجرت داده‌ها باید امکان تشخیص رکوردهای قدیمی ناقص یا مبهم را داشته باشد؛ ادغام خودکار رکوردهای متفاوت خطرناک است.

**اصل کلیدی:** مدل عمومی خوب، مدل «همه‌چیز یک Address است» نیست؛ مدل عمومی خوب، Union تایپ‌شده‌ای از هویت‌های معتبر پروتکل‌هاست.

---

## ۶. درس چهارم: Route و Hop باید قرارداد داده صریح داشته باشند

`RpcHop` در `reth-mev` نشان می‌دهد برای اجرای چند DEX، صرفاً داشتن دو Token و یک Pool کافی نیست. هر Hop ممکن است پارامترهای اختصاصی مانند Fee، Tick Spacing، Pool ID، Hook، Selector و Token Index داشته باشد.

### مدل پیشنهادی برای mev-scout

Route را به دو لایه تقسیم کنید:

1. **Domain Route:** هویت Pool و Tokenها، DEX، جهت و پارامترهای معنایی.
2. **Execution Route:** اطلاعات موردنیاز Adapter/Dispatcher برای اجرای دقیق، مانند selector، encoded parameters و مسیر Callback.

در کنار این دو، `RouteSchemaVersion` یا نسخه قرارداد API نگهداری شود.

### Validation پیش از Simulation

- پیوستگی مسیر: `token_out[i] == token_in[i+1]`؛
- تطبیق Chain ID همه Hopها؛
- سازگاری نوع Pool و فیلدهای الزامی؛
- معتبر بودن Tokenها و جهت Swap؛
- وجود Pool ID برای Poolهای شناسه‌محور؛
- اعتبار Fee، Tick Spacing و Hook؛
- محدودیت طول Route و تعداد Hop؛
- تشخیص Pool تکراری یا چرخه نامعتبر، مطابق قواعد Strategy.

**مزیت:** درخواست نامعتبر قبل از ورود به REVM رد می‌شود و هزینه CPU و زمان روی داده معیوب مصرف نمی‌شود.

---

## ۷. درس پنجم: Search Engine مستقل، چندمرحله‌ای و قابل سنجش باشد

`reth-mev` چند خانواده الگوریتم Search را در کنار موتور اجرای مسیر ارائه می‌کند. درس مهم، صرفاً کپی‌کردن Binary یا Ternary نیست؛ درس مهم، داشتن یک لایه Optimizer مستقل و قابل تعویض است.

### چرا یک الگوریتم کافی نیست؟

Profit برحسب Input Amount ممکن است به‌دلیل منحنی‌های AMM، Tick Crossing، Fee، Slippage، محدودیت Liquidity و رفتار Tokenها چندقله‌ای یا ناپیوسته باشد. الگوریتم‌های مبتنی بر فرض unimodal بودن، تضمین‌کننده Maximum سراسری نیستند.

### الگوریتم پیشنهادی برای نسخه اول mev-scout

```text
1) تعیین بازه معتبر مقدار ورودی
2) Coarse Grid: ارزیابی تعداد محدودی نقطه در بازه
3) شناسایی تمام ناحیه‌های امیدوارکننده، نه فقط یک ناحیه
4) Local Refinement در هر ناحیه
5) ارزیابی اطراف بهترین نقاط با دقت بالاتر
6) مقایسه جواب با حداقل یک روش مستقل یا Grid مرجع
7) ثبت Search Diagnostics و علت توقف
```

### رابط پیشنهادی

```rust
trait AmountOptimizer {
    fn optimize(
        &self,
        objective: &mut dyn FnMut(U256) -> Evaluation,
        bounds: SearchBounds,
        budget: SearchBudget,
    ) -> SearchResult;
}
```

این API صرفاً طرح معماری است؛ نوع‌های واقعی باید با ساختارهای موجود پروژه هماهنگ شوند.

### Diagnostics لازم

| داده | دلیل |
|---|---|
| تعداد Evaluation | سنجش هزینه واقعی Search |
| تعداد EVM Execution | جداسازی هزینه Optimizer از Execution |
| بهترین مقدار و سود | خروجی قابل مقایسه |
| تعداد Revert و علت‌ها | تشخیص مرزهای نامعتبر |
| نقاط شروع و ناحیه‌های Refinement | بازتولید Search |
| زمان کل و زمان هر Evaluation | تشخیص Bottleneck |
| علت توقف | رسیدن به Deadline، همگرایی یا Exhaustion |
| اختلاف با Grid/Reference | تخمین خطای Optimizer |

### نکته مهم

Search Optimization را در فاز اول از ML جدا نگه دارید. برای مسیرهای محدود، یک Optimizer عددی قابل توضیح و قابل Benchmark، Baseline قابل اعتمادتری از مدل یادگیری ماشین است. ML در آینده می‌تواند برای Ranking، Warm Start یا پیشنهاد Bounds استفاده شود؛ اما نتیجه نهایی باید با Simulation قطعی تأیید شود.

---

## ۸. درس ششم: Deadline و Parallelism باید Budget-aware باشند

Deadline مشترک برای Batch مسیرها ایده خوبی است؛ اما صرف وجود `timeout_ms` به معنای تضمین زمان پاسخ نیست. اگر یک اجرای EVM طولانی باشد، بررسی Deadline بین دو Evaluation ممکن است دیر انجام شود.

### توصیه اجرایی

- یک `SearchBudget` سراسری برای درخواست تعریف شود.
- Budget بین Routeها بر اساس اولویت و هزینه تخمینی تقسیم شود.
- برای هر Route سقف Evaluation و سقف زمان داشته باشیم.
- Thread Pool محدود و قابل پیکربندی باشد؛ از ایجاد Thread برای هر Route پرهیز شود.
- نتیجه ناقص باید `status = partial/timeout` و Diagnostics داشته باشد؛ نباید شبیه نتیجه کامل برگردد.
- اولویت Routeها بر اساس TVL، تازگی State، سود تخمینی و هزینه ارزیابی تنظیم شود.
- در فشار CPU، سیستم باید Backpressure داشته باشد و Batchهای جدید را بی‌نهایت Queue نکند.

### Metrics عملکرد

P50/P95/P99 زمان درخواست، زمان MDBX Read، زمان هر EVM Execution، تعداد Route در ثانیه، تعداد Evaluation در ثانیه، Timeout Rate و CPU per Batch باید ثبت شوند.

---

## ۹. درس هفتم: Replay واقعی تراکنش‌ها برای Live ارزشمند است، اما Strategy را تعیین نمی‌کند

قابلیت Replay تراکنش‌های قربانی در `reth-mev` یک Primitive مفید است: تراکنش‌ها به ترتیب روی State اعمال می‌شوند و Search می‌تواند روی State پس از آن‌ها انجام شود.

برای `mev-scout` این قابلیت می‌تواند مسیر توسعه Backrun و تحلیل اثر Pending Transactions را تقویت کند؛ اما نباید تمرکز اصلی Active Arbitrage را به یک سامانه صرفاً واکنشی تبدیل کند.

### الزامات Replay

برای هر تراکنش تا حد امکان باید داده واقعی و نوع تراکنش حفظ شود:

- Raw Signed Transaction یا Envelope معتبر؛
- Chain ID و Transaction Type؛
- Sender، Nonce، To، Value و Calldata؛
- Gas Limit و Fee Fields؛
- Access List و فیلدهای مخصوص نوع تراکنش، در صورت وجود؛
- ترتیب دقیق اجرای تراکنش‌ها؛
- نتیجه اجرا و وضعیت Revert.

اگر شبیه‌سازی از نسخه ساده‌شده تراکنش استفاده می‌کند، باید مشخص شود کدام فیلدها حذف شده‌اند و اثر آن‌ها روی دقت چیست.

### سناریوهای تست

- Replay یک تراکنش موفق؛
- Replay تراکنش Revertشده؛
- چند تراکنش متوالی از یک Sender با Nonceهای متوالی؛
- تراکنش‌های وابسته به Fee یا Block Environment؛
- تفاوت ترتیب دو تراکنش روی یک Pool؛
- Replay روی Snapshotهای متفاوت با ثبت Block Hash.

---

## ۱۰. درس هشتم: Simulation Profit را از Net PnL جدا کنیم

مقدار سودی که از اجرای قرارداد یا مسیر Swap برمی‌گردد لزوماً سود نهایی ربات نیست. `mev-scout` باید یک PnL Engine مستقل و واحد داشته باشد.

### مدل مفهومی

```text
Net PnL
 = Gross Token Profit
 - Gas Cost
 - Priority Fee / Builder Payment
 - Flash Loan Fee
 - Protocol / Transfer Fees not already included
 - Other Execution Costs
 - Risk Buffer
```

### قواعد جلوگیری از دوباره‌شماری

- اگر Swap Fee داخل Amount Out لحاظ شده، دوباره از Gross Profit کم نشود.
- اگر Flash Fee داخل قرارداد و خروجی Simulation لحاظ شده، دوباره کسر نشود.
- Gas Used با Fee واقعی/فرض‌شده همان Chain ضرب شود؛ Gas و Fee را با واحدهای متفاوت مخلوط نکنید.
- تبدیل سود و هزینه به Numeraire با نرخ یکسان و Snapshot زمانی مشخص انجام شود.
- Builder Payment و Tip فقط یک‌بار در مدل مالی منظور شوند.
- عدم قطعیت Inclusion و تغییر State باید به‌صورت Risk Buffer یا Expected Value جداگانه گزارش شود.

### خروجی استاندارد پیشنهادی

`gross_profit`, `gas_used`, `gas_cost_native`, `flash_fee`, `builder_payment`, `other_costs`, `risk_buffer`, `net_profit`, `profit_asset`, `valuation_source`, `assumptions`.

**قانون تصمیم:** هیچ Candidate صرفاً با `gross_profit > 0` اجازه ارسال نگیرد؛ Gate نهایی باید `net_profit > min_net_profit` و تمامی محدودیت‌های ریسک را بررسی کند.

---

## ۱۱. درس نهم: Access List قابلیت بهینه‌سازی است، نه تضمین کاهش هزینه

تولید Access List با اجرای بازرسی و اجرای مجدد می‌تواند برای محاسبه دقیق‌تر Gas مفید باشد. اما استفاده از Access List ممکن است در برخی تراکنش‌ها به‌علت هزینه خود فهرست، منفعت خالص نداشته باشد.

### روش صحیح ارزیابی

- همان Transaction و همان State را با و بدون Access List اجرا کنید.
- Gas Used و هزینه کل را مقایسه کنید.
- تعداد Addressها و Storage Keyها را اندازه بگیرید.
- نتیجه را به تفکیک DEX و نوع مسیر گزارش کنید.
- Access List را فقط وقتی استفاده کنید که صرفه‌جویی خالص و پایدار اثبات شود.

---

## ۱۲. درس دهم: Observability باید Search، State و EVM را از هم تفکیک کند

برای تشخیص اینکه کندی از کجاست، یک Duration کلی کافی نیست.

### Metricهای ضروری

| حوزه | Metricهای پیشنهادی |
|---|---|
| Explorer | Poolهای کشف‌شده، تازه/قدیمی، Duplicate، خطاهای RPC، Lag و Reorg Reconciliation |
| Live | Candidate Rate، Tip/Head Lag، Pending Queue، Drop و Retry |
| Route | تعداد Hop، نوع DEX، Poolهای تکراری، Routeهای ردشده در Validation |
| State | MDBX Read Latency، Cache Hit، Snapshot Age، Block Hash Mismatch |
| REVM | Execution Count، Execution Latency، Revert Reasons، Gas و State Diff |
| Search | Evaluation Count، Optimizer Time، Timeout، Best Improvement، Gap نسبت به Reference |
| PnL | Gross، هزینه‌ها، Net، Buffer، نرخ خطای برآورد |
| Submission | Simulated/Submitted/Inclusion/Success/Revert و علت شکست |

**توصیه:** Metricها باید برچسب Chain، Strategy، DEX، Route Length و Backend داشته باشند؛ ولی از Labelهای با Cardinality بسیار بالا مانند آدرس کامل هر Pool در سیستم Metrics عمومی پرهیز شود. جزئیات Pool را در Trace یا Event Log نگهداری کنید.

---

## ۱۳. درس یازدهم: RPC و قرارداد API بخشی از مرز اعتماد هستند

اگر Simulation به‌صورت Service یا RPC جداگانه ارائه شود، باید همانند یک سرویس محاسباتی پرهزینه محافظت شود.

### کنترل‌های لازم

- دسترسی شبکه محدود به Botهای مجاز؛
- Authentication در صورت عبور از شبکه مورداعتماد؛
- حداکثر اندازه Payload؛
- حداکثر تعداد Route و Hop؛
- حداکثر Evaluation و زمان؛
- محدودیت تعداد درخواست هم‌زمان؛
- Backpressure؛
- Request ID و Trace ID؛
- API Version و Schema Version؛
- Error Taxonomy پایدار؛
- عدم افشای جزئیات داخلی نود به مصرف‌کننده غیرمجاز.

برای نسخه اول `mev-scout` لازم نیست حتماً یک RPC عمومی ساخته شود. می‌توان همین مرز را به‌صورت Trait داخلی Rust تعریف کرد و فقط در صورت نیاز بعداً Transport را اضافه کرد.

---

## ۱۴. محدودیت‌های مهم reth-mev که نباید به mev-scout منتقل شوند

| محدودیت یا ریسک | تصمیم برای mev-scout |
|---|---|
| وابستگی به Fork و نسخه مشخص Reth | فقط در Backend اختیاری و پشت Adapter؛ Pin نسخه و تست Upgrade |
| فرض قواعد Ethereum/EIP-1559 | Chain Adapter؛ قواعد Fee و Block Environment مختص هر شبکه |
| فرض تک‌قله‌ای بودن تابع برای برخی Searchها | Coarse Grid و Multi-Region Refinement |
| Pool/Route از بیرون تأمین می‌شود | Explorer و Route Generator مالک این مسئولیت بمانند |
| Simulation مساوی تضمین Inclusion نیست | Risk Gate و Shadow/Live Validation |
| Calldata به Router مکمل وابسته است | Version/Bytecode Hash و Differential Contract Test |
| معیارهای Performance محدود | Benchmark و Metrics چندلایه |
| API بزرگ با فیلدهای اختیاری | Schema Validation و Tagged Types |

### نکته مهم درباره زنجیره‌های هدف

`reth-mev` یک ادغام با Reth است؛ EVM-Compatible بودن یک شبکه به معنی آن نیست که همان Fork یا همان State Provider بدون تغییر برای آن مناسب باشد. با توجه به اولویت Avalanche و بررسی Polygon/BSC در برنامه `mev-scout`، ابتدا باید امکان اجرای Reth و دسترسی State روی هر شبکه جداگانه اثبات شود. در غیر این صورت، الگوهای REVM/Search قابل انتقال‌اند، اما لایه Node/Provider باید Chain-specific باقی بماند.

---

## ۱۵. ریسک‌های موجود در mev-scout که این درس‌ها باید با آن‌ها ترکیب شوند

این بخش از مسائل شناخته‌شده در ممیزی قبلی `mev-scout` استفاده می‌کند؛ این‌ها صرفاً مشکلات `reth-mev` نیستند.

| ریسک شناخته‌شده | اثر | اصلاح پیشنهادی |
|---|---|---|
| هویت Pool مبتنی بر Address | برخورد یا از دست رفتن هویت V4/Balancer | `PoolIdentity` پروتکل‌محور و مهاجرت دیتابیس |
| از دست رفتن Pool ID در V4/Balancer/Infinity | شبیه‌سازی یا Route اشتباه | نگهداری Pool ID و Manager/Vault در تمام مسیرها |
| باقی ماندن Rankهای قدیمی و بارگذاری Union | Live ممکن است Poolهای خارج از مجموعه فعال را مصرف کند | Active Set Snapshot، حذف/غیرفعال‌سازی اتمیک و TTL روشن |
| تبدیل خطای `getLogs` به نتیجه خالی و جلو بردن Watermark | از دست رفتن بی‌صدای داده کشف | خطا باید Fail/Retry شود؛ Watermark فقط بعد از موفقیت کامل جلو برود |
| نبود Signal برای Truncation | تصور پوشش کامل در حالی که داده قطع شده است | خروجی Scan باید `complete/truncated/failed` داشته باشد |
| نبود تطبیق Hash برای Reorg | باقی ماندن Pool/Logهای نامعتبر | ذخیره Block Hash و Reconciliation با Common Ancestor |

**ترتیب اولویت:** این خطاهای صحت داده و هویت Pool باید قبل از بهینه‌سازی میلی‌ثانیه‌ای Search اصلاح شوند. سرعت روی داده اشتباه فقط خطای بیشتری را سریع‌تر تولید می‌کند.

---

## ۱۶. برنامه اجرایی پیشنهادی برای mev-scout

### فاز صفر: تثبیت قرارداد داده و صحت Explorer

**هدف:** قابل اعتماد کردن ورودی Simulation.

- [ ] طراحی و پیاده‌سازی `PoolIdentity` چندپروتکلی.
- [ ] حفظ Pool ID و Manager/Vault برای V4 و Balancer و پروتکل‌های مشابه.
- [ ] اصلاح Active Pool Set و رفتار Rankهای منقضی.
- [ ] اصلاح خطاهای `getLogs` و قواعد Watermark.
- [ ] افزودن وضعیت `complete/truncated/failed` به Scan Result.
- [ ] افزودن Block Hash و Reorg Reconciliation.
- [ ] ساخت تست مهاجرت برای رکوردهای Pool قدیمی.

**خروجی قابل قبول:** هیچ خطای RPC یا Scan ناقصی به‌عنوان کشف موفق ثبت نشود؛ Poolهای دارای هویت متفاوت با هم ادغام نشوند.

### فاز یک: تعریف Simulation Contract مستقل

**هدف:** جدا کردن Simulation از جزئیات Transport و Node.

- [ ] تعریف `SimulationRequest`, `SimulationResult`, `SimulationContext`.
- [ ] تعریف `StateSnapshotId` شامل Chain ID، Block Number و Hash.
- [ ] تعریف `BlockEnv` مستقل از State Snapshot.
- [ ] تعریف `SimulationBackend` Trait.
- [ ] حفظ Backend فعلی REVM پشت همین Trait.
- [ ] خروجی Diagnostics و Error Taxonomy استاندارد.

**خروجی قابل قبول:** Live و Explorer فقط با قرارداد مستقل کار کنند و از جزئیات داخلی Backend اطلاع نداشته باشند.

### فاز دو: Optimizer و Benchmark

**هدف:** یافتن مقدار بهینه قابل اتکا با بودجه زمانی مشخص.

- [ ] تعریف `AmountOptimizer` Trait.
- [ ] ایجاد Grid Baseline.
- [ ] افزودن Local Refinement چندناحیه‌ای.
- [ ] پیاده‌سازی/مقایسه Binary، Ternary و Golden در صورت نیاز.
- [ ] ثبت تعداد Evaluation و دلیل توقف.
- [ ] اجرای Benchmark روی Routeهای تاریخی و واقعی.
- [ ] اندازه‌گیری فاصله جواب Optimizer از Grid مرجع.

**خروجی قابل قبول:** برای مجموعه تست ثابت، بهترین جواب و زمان هر الگوریتم قابل مقایسه باشد و هیچ الگوریتمی بدون شواهد Benchmark به‌عنوان پیش‌فرض قطعی انتخاب نشود.

### فاز سه: Replay و Backrun به‌عنوان قابلیت مجزا

**هدف:** تقویت شبیه‌سازی Live بدون وابسته کردن Active Arbitrage به Mempool.

- [ ] تعریف ورودی Replay با Transaction Envelope واقعی.
- [ ] حفظ ترتیب و نتیجه هر تراکنش.
- [ ] اضافه کردن Replay Session ایزوله.
- [ ] اجرای Search روی State پس از Replay.
- [ ] مقایسه با State/نتیجه اجرای مرجع در بلاک واقعی.

**خروجی قابل قبول:** Replay ترتیب و اثر تراکنش‌ها را حفظ کند و اختلاف‌ها قابل تشخیص باشند.

### فاز چهار: Reth Backend آزمایشی

**هدف:** اثبات یا رد ارزش In-node State Access.

- [ ] ساخت Prototype فقط برای یک شبکه و یک DEX/Route محدود.
- [ ] استفاده از Snapshot یکسان در Backend فعلی و Backend جدید.
- [ ] مقایسه State، AmountOut، Revert و Gas.
- [ ] مقایسه Latency و Throughput در بارهای مختلف.
- [ ] بررسی هزینه نگهداری Fork و Upgrade.
- [ ] تصمیم Go/No-Go بر اساس داده.

**خروجی قابل قبول:** تصمیم درباره Reth Backend بر پایه Simulation Parity و Benchmark، نه صرفاً جذابیت معماری.

### فاز پنج: Net PnL و Submission Gate

**هدف:** جلوگیری از ارسال Candidate با سود ظاهری.

- [ ] تعریف Net PnL Engine واحد.
- [ ] ثبت منبع نرخ تبدیل و واحدها.
- [ ] جلوگیری از Double Counting هزینه‌ها.
- [ ] افزودن Min Net Profit و Risk Buffer.
- [ ] تفکیک Simulation Success از Submission و Inclusion Success.

---

## ۱۷. ماتریس تست و معیار پذیرش

| تست | ورودی ثابت | معیار پذیرش |
|---|---|---|
| Pool Identity | آدرس و Pool IDهای متفاوت | هویت‌های متفاوت هرگز Merge نشوند |
| Route Validation | Route با Hop نامعتبر | قبل از REVM رد شود و علت مشخص باشد |
| State Isolation | چند مقدار برای یک Route | هر اجرا از State پایه یکسان شروع کند |
| Replay Ordering | دو تراکنش با ترتیب متفاوت | تفاوت State با ترتیب واقعی سازگار باشد |
| Simulation Parity | یک Snapshot و Env در دو Backend | اختلاف خروجی در حد تعریف‌شده و قابل توضیح باشد |
| Optimizer Accuracy | Grid مرجع و Optimizer | فاصله سود/مقدار از آستانه توافق‌شده بیشتر نشود |
| Deadline | Batch بزرگ و Budget محدود | وضعیت Partial/Timeout صریح باشد؛ نتیجه ناقص کامل اعلام نشود |
| Reorg | تغییر Hash بلاک در ارتفاع مشترک | داده وابسته به شاخه قدیمی اصلاح یا غیرفعال شود |
| Net PnL | هزینه‌های شناخته‌شده | همه هزینه‌ها یک‌بار و با واحد درست اعمال شوند |
| Chain Adapter | زنجیره‌های هدف | Fee/Env و State semantics مختص همان Chain تأیید شود |

### Golden Dataset پیشنهادی

برای هر DEX و نوع Pool، تعدادی Snapshot ثابت ذخیره شود که شامل این موارد باشد:

- Block Number و Hash؛
- Pool Identity و پارامترهای آن؛
- Route و مقدار ورودی؛
- مقدار خروجی مورد انتظار؛
- Gas و نتیجه Revert؛
- تغییرات Storage مهم؛
- منبع داده و نسخه قرارداد.

این Dataset باید در CI برای جلوگیری از Regression استفاده شود. داده تست نباید فقط از مسیرهای سودآور انتخاب شود؛ موارد Revert، Tick Crossing، Liquidity کم، Tokenهای غیرمعمول و مسیرهای چندپروتکلی هم باید وجود داشته باشند.

---

## ۱۸. تصمیم‌های پیشنهادی: Adopt / Adapt / Defer

| الگو از reth-mev | تصمیم | نحوه برخورد در mev-scout |
|---|---|---|
| جداسازی RPC از Engine | Adopt | قرارداد داخلی/Transport مستقل |
| State Snapshot مجزا از BlockEnv | Adopt | مدل صریح و قابل Replay |
| Cache/Overlay ایزوله برای هر آزمایش | Adopt | اصل اجباری Simulation |
| Search Strategy قابل انتخاب | Adopt | Optimizer Trait و Benchmark |
| Deadline مشترک | Adapt | Budget سلسله‌مراتبی + Backpressure |
| Replay تراکنش قربانی | Adapt | قابلیت مستقل برای Backrun/Live |
| Access List Inspector | Defer | پس از اثبات هزینه/فایده خالص |
| Greedy Flash Allocation | Defer | بعد از داشتن Optimizer Baseline و PnL معتبر |
| Fork کامل Reth | Defer | فقط در صورت اثبات برتری Backend |
| Router/Calldata مکمل | Defer | نیازمند ممیزی قرارداد و Bytecode جداگانه |
| Sandwich pipeline | Defer | خارج از اولویت Active Arbitrage فعلی؛ Primitiveهای Replay قابل استفاده‌اند |

---

## ۱۹. Backlog پیشنهادی به ترتیب اولویت

### P0 - صحت و یکپارچگی داده

1. `PoolIdentity` تایپ‌شده و migration برای Pool ID.
2. Reorg-safe Explorer و نگهداری Block Hash.
3. اصلاح `getLogs` failure handling و Watermark.
4. Active Pool Set و حذف Rankهای کهنه.
5. Route Validation قبل از Simulation.

### P1 - صحت و قابلیت سنجش Simulation

1. `StateSnapshotId` و `BlockEnv` مستقل.
2. ایزوله‌سازی Cache/Overlay برای هر Evaluation.
3. Diagnostics و Error Taxonomy.
4. Golden Dataset و Differential Tests.
5. جداسازی Optimizer از REVM Execution.

### P2 - کارایی و استراتژی‌های توسعه‌ای

1. Coarse Grid + Multi-Region Refinement.
2. Deadline Budget و Thread Pool محدود.
3. Replay Session برای تراکنش‌های واقعی.
4. Net PnL Engine و Risk Gate.
5. Benchmark Reth Backend و در صورت توجیه فنی، Prototype.

---

## ۲۰. ساختار ماژولی پیشنهادی در کد mev-scout

نام‌ها پیشنهادی‌اند و باید با ساختار واقعی Workspace تطبیق داده شوند:

```text
core/
  domain/
    pool_identity.rs
    dex_kind.rs
    route.rs
    chain.rs

  explorer/
    scanner.rs
    logs.rs
    reorg.rs
    active_set.rs

  live/
    head.rs
    pending.rs
    candidate.rs

  simulation/
    mod.rs
    request.rs
    result.rs
    snapshot.rs
    block_env.rs
    backend.rs
    revm_backend.rs
    replay.rs
    diagnostics.rs

  optimizer/
    mod.rs
    bounds.rs
    grid.rs
    binary.rs
    ternary.rs
    refinement.rs
    budget.rs

  pnl/
    model.rs
    valuation.rs
    gas.rs
    flash_fee.rs
    risk.rs

  execution/
    calldata.rs
    tx_builder.rs
    submission.rs

  tests/
    fixtures/
    golden/
    differential/
    replay/
    benchmarks/
```

این ساختار به معنی انتقال اجباری همه فایل‌ها یا ایجاد Crateهای متعدد از روز اول نیست. ابتدا مرزهای منطقی و Traitها تثبیت شوند؛ جداسازی Crate فقط وقتی انجام شود که استقلال Build، مالکیت یا وابستگی واقعاً مفید باشد.

---

## ۲۱. معیار Go / No-Go برای افزودن Reth Backend

Reth Backend فقط وقتی ارزش ورود به هسته را دارد که همه شروط زیر با داده واقعی بررسی شوند:

- Simulation Parity برای مسیرهای پشتیبانی‌شده اثبات شده باشد.
- مزیت Latency یا Throughput در بار واقعی، معنادار و تکرارپذیر باشد.
- هزینه Sync، Storage، عملیات و نگهداری Node مشخص باشد.
- نسخه Reth و REVM قابل Pin و Upgrade آن قابل تست باشد.
- شبکه هدف واقعاً توسط Node/Provider انتخابی پشتیبانی شود.
- اختلاف State و Reorg قابل تشخیص باشد.
- Backend جدید باعث قفل‌شدن Explorer و Live به Reth نشود.

اگر فقط Latency بهتر شود ولی Simulation Parity یا هزینه نگهداری قابل قبول نباشد، تصمیم صحیح می‌تواند نگه‌داشتن Backend فعلی باشد.

---

## ۲۲. نتیجه نهایی

بزرگ‌ترین درس `reth-mev` برای `mev-scout` این نیست که «یک Reth Fork بسازیم». درس اصلی این است که **موتور کشف فرصت، موتور اجرای EVM، موتور بهینه‌سازی مقدار، موتور محاسبه سود و لایه ارسال باید مستقل ولی با قراردادهای داده دقیق به هم متصل شوند.**

پیشنهاد نهایی:

1. ابتدا مشکلات هویت Pool، Pool ID، Watermark، Truncation و Reorg در Explorer برطرف شوند.
2. سپس Simulation Contract مستقل و قابل استفاده برای Backend فعلی تعریف شود.
3. Optimizer چندمرحله‌ای با Grid مرجع و Diagnostics ساخته و Benchmark شود.
4. Replay واقعی تراکنش‌ها به‌عنوان قابلیت جداگانه اضافه شود.
5. Net PnL و Risk Gate پیش از Transaction Builder قرار بگیرند.
6. Reth Backend فقط به‌صورت Prototype و با معیار Go/No-Go ارزیابی شود.

**قاعده طلایی:** اول صحت State و هویت Pool، بعد صحت Simulation، سپس کیفیت Optimization و در آخر سرعت. بهینه‌سازی زودهنگام روی داده ناقص یا Simulation غیرقطعی، مزیت رقابتی ایجاد نمی‌کند.

---

## منابع و فایل‌های مرجع

### مخازن

- `reth-mev`: https://github.com/AndreyMashukov/reth-mev
- `adaptive-mev-router`: https://github.com/AndreyMashukov/adaptive-mev-router
- Reth: https://github.com/paradigmxyz/reth
- REVM: https://github.com/bluealloy/revm
- Alloy: https://github.com/alloy-rs/alloy

### فایل‌هایی که در بررسی قبلی برای مطالعه ساختار مطرح شدند

- `reth-mev/Cargo.toml`
- `reth-mev/src/main.rs`
- `reth-mev/src/rpc/mev_api.rs`
- `reth-mev/src/rpc/types.rs`
- `reth-mev/src/rpc/search.rs`
- `reth-mev/src/rpc/execute_sim.rs`
- مستندات RPC مخزن، در صورت وجود در شاخه بررسی‌شده

### ملاحظات استفاده از این سند

این فایل یک سند تصمیم‌سازی و Backlog معماری است؛ جایگزین Audit کد فعلی `mev-scout` یا Audit مستقل قراردادهای `adaptive-mev-router` نیست. پیش از هر تغییر باید مسیرهای واقعی کد، تست‌ها، نسخه وابستگی‌ها و رفتار زنجیره هدف در Commit جاری `mev-scout` دوباره بررسی شوند.
