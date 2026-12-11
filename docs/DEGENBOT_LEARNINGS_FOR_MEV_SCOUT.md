# درس‌های معماری Degenbot برای پروژه mev-scout

**نوع سند:** یادداشت مهندسی و پیشنهادهای معماری  
**تاریخ:** ۹ دسامبر ۲۰۲۶  
**مبنای بررسی:** شاخه `main` مخزن `BowTiedDevil/degenbot`، در بررسی انجام‌شده در ۷ دسامبر ۲۰۲۶  
**مخاطب:** توسعه‌دهندگان `mev-scout`  
**وضعیت:** پیشنهاد فنی؛ نیازمند تطبیق با وضعیت فعلی کد `mev-scout` پیش از تبدیل به تسک اجرایی

---

## ۱. هدف و محدوده

این سند حاصل استخراج درس‌های معماری و مهندسی از پروژه Degenbot است تا مشخص کند کدام الگوها برای `mev-scout` ارزش اقتباس دارند، کدام موارد باید با معماری خودمان سازگار شوند و کدام تصمیم‌ها را نباید صرفاً به‌دلیل استفاده Degenbot از آن‌ها کپی کنیم.

این سند **پیشنهاد بازنویسی کامل mev-scout نیست** و ادعا نمی‌کند تمام قابلیت‌های Degenbot در محیط واقعی و با سودآوری Production اثبات شده‌اند. بررسی ما روی ساختار مخزن، Crateها، مستندات معماری و ADRهای قابل مشاهده متمرکز بود. بنابراین، وجود یک زیرسیستم یا تست به‌تنهایی اثبات‌کننده عملکرد عملیاتی، پوشش کامل بازار یا سودآوری آن نیست.

### تصویر کلی از Degenbot در زمان بررسی

- پروژه در مسیر انتقال بخش‌های اصلی به Rust است؛ Workspace مشاهده‌شده نسخه `0.6.0-alpha.21` داشت.
- ساختار Rust شامل حدود ۳۳ Crate اصلی به‌علاوه Crateهای vendored مربوط به `evm2` بود.
- Python بیشتر نقش API، driver، سازگاری و لایه اتصال را داشت؛ بخش مهمی از منطق محاسباتی و Hot Path در Rust قرار گرفته بود.
- SQLite برای بخشی از persistence استفاده می‌شد.
- معماری، مرزهای نسبتاً مشخصی میان Pool/Math، Pathfinding، Simulation، Bot Orchestration و Submission تعریف کرده بود.
- در ADR-091، REVM به‌طور کامل بازنشسته و `evm2` به‌عنوان EVM runtime پروژه انتخاب شده بود.
- ADR-108 درباره دامنه جست‌وجو و تفاوت میان جواب کاندید، محدودشده و قابل‌گواهی بحث می‌کرد؛ وضعیت آن در زمان بررسی `proposed` بود و نباید متن آن را تصمیم نهایی فرض کرد.

> **برداشت اصلی:** ارزش Degenbot برای ما بیشتر در مهندسی State، شبیه‌سازی AMM، Solver، Parity Testing و تفکیک مسئولیت‌هاست؛ نه در کپی‌کردن کل Bot یا جایگزین‌کردن Explorer خودمان.

---

## ۲. تصمیم‌های کلیدی پیشنهادی برای mev-scout

| اولویت | درس استخراج‌شده | تصمیم پیشنهادی برای mev-scout | دلیل |
|---|---|---|---|
| P0 | هویت Pool باید مستقل از نوع DEX و شکل آدرس باشد | مدل هویت مرکب برای Pool تعریف شود؛ شامل Chain، Protocol/Family، Version و شناسه اختصاصی Pool | آدرس به‌تنهایی برای V4، Balancer و بعضی Poolهای چندشناسه‌ای کافی نیست |
| P0 | State و Swap Simulation باید از RPC و DB جدا باشند | هر خانواده AMM یک مدل State مشخص و تابع شبیه‌سازی محلی و deterministic داشته باشد | تست‌پذیری، سرعت و replay بهتر می‌شود |
| P0 | خطای Ingestion نباید به‌صورت موفقیت خالی ثبت شود | نتیجه اسکن باید وضعیت کامل/ناقص/ناموفق و بازه پوشش‌داده‌شده را اعلام کند؛ watermark تنها پس از ثبت موفق و کامل جلو برود | جلوگیری از حذف بی‌صدای Event و خراب‌شدن State |
| P0 | Reorg بخشی از طراحی Ingestion است، نه یک استثنا | Block Hash و Parent Hash در checkpointها ذخیره و بازسازگاری در صورت تغییر زنجیره انجام شود | جلوگیری از باقی‌ماندن State مبتنی بر شاخه orphan |
| P0 | Local Simulation باید با اجرای واقعی قرارداد مقایسه شود | Parity Gate برای AMM math و اجرای تراکنش اضافه شود | Quote مثبت به‌تنهایی مدرک فرصت واقعی نیست |
| P1 | Pathfinding و Pool Simulation مسئولیت‌های متفاوت‌اند | Graph/Pathfinding مستقل از خانواده‌های AMM باشد؛ Quote و اجرای مسیر از Adapterهای Pool استفاده کند | توسعه خانواده‌های جدید آسان‌تر می‌شود |
| P1 | هر Solver همیشه جواب بهینه قابل اثبات نمی‌دهد | نوع نتیجه جست‌وجو و دامنه اعتبار آن صریح باشد: Candidate، Bounded و Certified | جلوگیری از ادعای بیش از حد درباره Optimality |
| P1 | Simulation واقعی فقط Swap Quote نیست | لایه REVM باید State/Code/Storage، Context، Overrides و خروجی Revert/Gas/State Diff را مدیریت کند | اعتبارسنجی رفتار کل تراکنش و Flash Loan/Executor |
| P1 | Submission یک چرخه عمر مستقل دارد | Nonce، Fee، Signing، Relay، Receipt، Replacement و Reorg در یک چرخه مستقل مدیریت شوند | جداسازی تصمیم سودآوری از اجرای قابل‌اعتماد |
| P2 | توسعه هم‌زمان بدون قراردادهای روشن شکننده است | Interfaceهای پایدار و Worker Budget/Telemetry اضافه شوند | کنترل concurrency و تشخیص bottleneck |

### پنج تصمیمی که باید زودتر از بقیه گرفته شوند

1. **Pool identity را اصلاح کنیم.** تا وقتی Pool در همه لایه‌ها با یک شناسه یکتا و بدون ابهام نمایش داده نشود، توسعه Solver و State Cache روی پایه ناپایدار انجام می‌شود.
2. **State را از I/O جدا کنیم.** RPC فقط State را دریافت کند؛ تابع Swap آن را محلی مصرف کند و خروجی قابل تکرار بدهد.
3. **Ingestion را fail-closed کنیم.** خطای RPC، محدودیت تعداد Log یا ناقص‌بودن Batch نباید مثل اسکن موفق رفتار کند.
4. **Parity را دروازه انتشار کنیم.** تغییر در Math یا Solver تا عبور از Golden/On-chain/Fork Parity وارد مسیر Live نشود.
5. **نتیجه Solver را صادقانه گزارش کنیم.** «بهترین جواب پیدا شده» با «بهینه سراسری اثبات‌شده» یکسان نیست.

---

## ۳. نقشه معماری Degenbot و برداشت برای mev-scout

Degenbot مسئولیت‌ها را به چند لایه تقسیم کرده است. نام Crateها و جزئیات ممکن است با تغییر شاخه عوض شوند؛ این نقشه بازنمایی معماری مشاهده‌شده در زمان بررسی است.

```mermaid
flowchart TB
    subgraph Shell[رابط‌ها و Shellها]
      PY[Python API / Driver]
      CLI[CLI]
      FFI[PyO3 / FFI]
    end
    subgraph Engine[لایه Engine]
      BOT[Bot Orchestration]
      ARB[Arbitrage / Strategy]
      SIM[Transaction Simulation]
      SUB[Submission / Relay]
      WORK[Workers / Fleet]
    end
    subgraph Foundation[لایه Foundation]
      POOLS[Pool State + AMM Math]
      PATH[Pathfinding]
      ING[Ingestion + Event Hub]
      DB[Persistence]
      RPC[RPC / Chain Access]
      CORE[Primitives / Core / Decoders]
    end
    PY --> FFI
    CLI --> BOT
    FFI --> BOT
    BOT --> ARB
    BOT --> WORK
    ARB --> PATH
    ARB --> POOLS
    ARB --> SIM
    BOT --> ING
    ING --> RPC
    ING --> DB
    ING --> POOLS
    SIM --> RPC
    BOT --> SUB
    POOLS --> CORE
    PATH --> CORE
    DB --> CORE
```

### برداشت معماری

- لایه Pool نباید بداند داده از کدام RPC آمده است.
- Pathfinding نباید فرمول داخلی هر AMM را در خود تکرار کند.
- Arbitrage Orchestration باید کاندیدها را تولید و اولویت‌بندی کند، نه اینکه مستقیماً RPC، Math و Relay را در یک تابع بزرگ ترکیب کند.
- Simulation باید اجرای تراکنش را بررسی کند؛ Swap quote صرفاً یک زیرمسئله آن است.
- Submission باید پس از تصمیم‌گیری درباره فرصت وارد عمل شود و lifecycle مستقل خود را داشته باشد.
- Python/CLI می‌تواند برای کنترل و توسعه مفید باشد، اما Hot Path و منطق حساس به latency باید مرز روشن و هزینه قابل اندازه‌گیری داشته باشند.

---

## ۴. درس‌ها به تفکیک زیرسیستم

### ۴.۱ Pool State و AMM Math — مهم‌ترین بخش قابل اقتباس

Degenbot در `degenbot-pools` مدل Pool، State، Simulation و Solver را از هم تفکیک کرده است. الگوی ارزشمند آن این است که وضعیت Pool ابتدا از بیرون دریافت می‌شود و سپس محاسبات Swap روی یک Snapshot محلی انجام می‌گیرد؛ محاسبه اصلی نباید در میانه کار منتظر RPC یا DB بماند.

**برای mev-scout:**

- برای هر Family یک مدل State مشخص تعریف شود؛ مثلاً V2 reserves، V3/V4 sqrtPrice/tick/liquidity و ساختارهای خاص Curve/Balancer.
- توابع `quote_exact_in`، `quote_exact_out` یا معادل‌های موردنیاز، تا حد ممکن pure و deterministic باشند.
- تفاوت‌های rounding، fee، tick crossing، fee growth، hook effects و token scaling در Adapter همان Family محصور شود.
- Snapshot باید به Block Hash/Number و نسخه State متصل باشد؛ Quote بدون شناسه Snapshot قابل ممیزی نیست.
- برای محاسبات حساس از integer/fixed-point math استفاده شود؛ تبدیل بی‌ضابطه به float برای تصمیم نهایی PnL یا مقدار Swap قابل قبول نیست.

**نکته مهم:** یک Interface عمومی به معنی یکسان‌بودن مدل همه AMMها نیست. V2، Concentrated Liquidity، StableSwap و Weighted Pool رفتارهای ریاضی متفاوت دارند. Interface باید قرارداد مشترک بدهد، نه اینکه تفاوت الگوریتمی را پنهان کند.

### ۴.۲ Solver و حدود ادعای Optimality

یکی از عمیق‌ترین درس‌ها از ADR-108 این است که روش جست‌وجو باید متناسب با تابع سود و فرض‌های ریاضی همان Family انتخاب شود. فرض‌هایی مانند Unimodality ممکن است برای برخی مدل‌ها یا دامنه‌ها کار کنند، اما نباید به Curve StableSwap یا هر Hook سفارشی تعمیم داده شوند.

**پیشنهاد برای مدل خروجی Solver:**

| وضعیت خروجی | معنی | نحوه استفاده |
|---|---|---|
| `Candidate` | یک جواب سودده یا بهترین جواب مشاهده‌شده پیدا شده، اما کران یا اثبات کافی وجود ندارد | مناسب اکتشاف و Simulation بعدی؛ نه ادعای بهینگی |
| `Bounded` | جست‌وجو در دامنه مشخص انجام شده و کران/محدوده خطا یا کیفیت قابل گزارش است | مناسب تصمیم‌گیری با حاشیه اطمینان و سقف ریسک |
| `Certified` | با فرض‌ها و دامنه مستند، شرایط لازم برای بهینگی یا کران قابل اتکا اثبات/بررسی شده است | فقط برای Family/مدلی که شواهد و تست‌های آن این ادعا را پشتیبانی کند |

این نام‌ها یک **پیشنهاد برای mev-scout** هستند؛ نباید آن‌ها را به‌عنوان API موجود Degenbot تلقی کرد. در هر خروجی باید دامنه جست‌وجو، قیود، روش، تعداد ارزیابی، حد بالای سود احتمالی (در صورت وجود) و علت پایان جست‌وجو ثبت شود.

**قانون:** اگر Hook یا منطق خاصی اثر Swap را تغییر دهد و مدل تحلیلی آن شناخته‌شده نباشد، Solver باید به مسیر Black-box re-quote/Simulation برود یا با دلیل روشن فرصت را رد کند؛ نباید با مدل ساده‌شده وانمود کند نتیجه دقیق است.

### ۴.۳ Pathfinding — گراف مستقل از منطق AMM

`degenbot-pathfinding` به‌عنوان لایه‌ای مستقل از DB، Tokio و PyO3 طراحی شده است. این جداسازی برای ما ارزشمند است: مسیرها با گراف Token/Pool کشف شوند و جزئیات Swap در Pool Adapter باقی بماند.

**برای mev-scout:**

- گراف باید چندمسیره و چند-hop را پشتیبانی کند، اما از تکرار بی‌مورد Token/Pool جلوگیری کند.
- محدودیت Hop، Top-K، حداقل liquidity/TVL، pruning مبتنی بر قیمت یا bound و بودجه زمانی/محاسباتی داشته باشد.
- مسیرهای تولیدشده باید به شناسه دقیق Pool و Snapshot State اشاره کنند؛ Token pair به‌تنهایی کافی نیست.
- به‌روزرسانی Graph از تغییرات Pool Registry/State جدا باشد تا بتوان آن را incremental کرد.

**محدودیت قابل توجه:** DFS یا هر جست‌وجوی مسیر روی گراف بزرگ می‌تواند دچار انفجار ترکیبی شود. تعداد مسیر بیشتر لزوماً به معنای فرصت بهتر نیست. Pathfinding تنها فرصت‌های قابل بررسی را پیشنهاد می‌دهد؛ Simulation و محاسبه هزینه، تصمیم نهایی را تعیین می‌کنند.

همچنین، معماری Pathfinding/Pool Registration در Degenbot نباید با یک Explorer جامع برای کشف همه Poolهای جدید روی زنجیره یکی فرض شود. `mev-scout` باید مزیت Explorer فعال و پوشش وسیع خود را حفظ کند.

### ۴.۴ Transaction Simulation — الگو را اقتباس کنیم، موتور را نه

در نسخه بررسی‌شده، `degenbot-simulation` از `evm2` استفاده می‌کرد و ADR-091 بازنشستگی کامل REVM را ثبت کرده بود. این تصمیم وابسته به نیازها و مسیر توسعه Degenbot است؛ برای `mev-scout` دلیل کافی برای جایگزینی REVM محسوب نمی‌شود.

**الگوهای قابل انتقال به mev-scout:**

- جداسازی Simulation از Arbitrage Strategy و Submission.
- گرفتن Block/Execution Context مشخص و قابل بازسازی.
- مدیریت Account/Code/Storage/Balance، State Overrides و داده‌های موردنیاز قراردادها.
- cache و prefetch برای Storage/Code/Hot Slots، همراه با اعتبارسنجی وابستگی به Block/State.
- ثبت Return Data، Revert، Gas، State Changes و trace/access-list در حدی که برای تشخیص خطا و تصمیم نیاز است.
- replay تراکنش یا سناریو برای بازتولید باگ.

**چرا REVM را فعلاً حفظ کنیم؟**

چون معماری فعلی هدف `mev-scout` از REVM برای Simulation استفاده می‌کند. مهاجرت به موتور دیگر باید فقط با benchmark و شواهدی مانند throughput، سازگاری با opcode/precompileها، هزینه نگهداری، قابلیت replay و parity انجام شود؛ نه به‌خاطر شباهت به یک پروژه دیگر.

**اصل مهم:** شبیه‌سازی Swap در حافظه و شبیه‌سازی تراکنش EVM دو سطح متفاوت‌اند. اولی می‌گوید AMM بر اساس مدل محلی چه خروجی‌ای می‌دهد؛ دومی می‌سنجد قراردادها، Flash Loan، Executor، approvals، fees و تعاملات دیگر در اجرای واقعی چه نتیجه‌ای می‌دهند.

### ۴.۵ Ingestion، Event Hub و Pool Updater

الگوی Event Ingestion و fanout در Degenbot نشان می‌دهد دریافت Log، انتشار Event و اعمال تغییر روی State بهتر است از هم جدا باشند.

**الزامات پیشنهادی برای mev-scout:**

1. هر Batch اسکن با `chain_id`، بازه Block، Block Hashها، منبع RPC و وضعیت کامل‌بودن ثبت شود.
2. نتیجه Ingestion دست‌کم سه حالت داشته باشد: `Complete`، `Partial`، `Failed`.
3. خطای `getLogs`، سقف Provider، truncation یا ناقص‌بودن pagination نباید به لیست خالی موفق تبدیل شود.
4. Watermark فقط بعد از ذخیره پایدار Eventها و تأیید کامل بودن بازه جلو برود.
5. Eventها idempotent باشند؛ اجرای مجدد بازه نباید duplicate یا double-apply ایجاد کند.
6. Reorg با Block Hash/Parent Hash تشخیص داده شود و Stateهای مشتق‌شده از شاخه حذف‌شده rollback/rebuild شوند.
7. برای Logهای مهم، Receipt/Transaction یا روش تأیید مکمل در موارد لازم وجود داشته باشد؛ event signature به‌تنهایی تضمین کشف همه مدل Pool نیست.

این بخش برای mev-scout حیاتی است؛ یک Solver عالی روی State ناقص، خروجی قابل اعتماد تولید نمی‌کند.

### ۴.۶ Bot Orchestration و Strategy

Degenbot، Bot Orchestration را از Pool Math و Execution جدا کرده است. درس این نیست که حتماً همان تعداد Crate یا همان نام‌گذاری را استفاده کنیم؛ درس این است که یک Coordinator نباید منطق تمام زیرسیستم‌ها را در خود دفن کند.

**برای mev-scout:**

- Orchestrator جریان را مدیریت کند: دریافت Block/State، انتخاب Pool/Path، فراخوانی Solver، Simulation و ارسال به Execution.
- Strategyها به Context و Interfaceهای مشخص دسترسی داشته باشند؛ نه به جزئیات داخلی DB یا RPC.
- هر مرحله یک خروجی قابل ثبت و علت رد/قبول داشته باشد.
- بودجه CPU، تعداد taskها، مهلت هر مرحله و backpressure مشخص باشد.

### ۴.۷ Submission و Lifecycle تراکنش

`degenbot-submission` نشان می‌دهد ارسال تراکنش نباید یک تابع ساده `send_transaction()` باشد. بخش‌های Signer، Fee Policy، Dispatcher، Relay، Bundle، Receipt Monitor و Nonce/Submission Ledger باید مسئولیت روشن داشته باشند.

**چرخه پیشنهادی برای mev-scout:**

```mermaid
stateDiagram-v2
  [*] --> Prepared
  Prepared --> Signed
  Signed --> Submitted
  Submitted --> Pending
  Pending --> Included
  Pending --> Replaced
  Pending --> Expired
  Included --> Reverted
  Included --> Finalized
  Included --> Orphaned
  Orphaned --> Pending
  Replaced --> Submitted
  Expired --> [*]
  Finalized --> [*]
  Reverted --> [*]
```

این نمودار وضعیت‌های مفهومی را نشان می‌دهد؛ جزئیات State Machine باید با نوع شبکه، Builder/Relay، ارسال عمومی یا خصوصی و سیاست Nonce هماهنگ شود.

**مواردی که باید ثبت شوند:** فرصت مرجع، nonce lease، hash تراکنش، مسیر ارسال، fee parameters، زمان‌های امضا/ارسال/پاسخ، block inclusion، revert reason، replacement lineage و وضعیت نهایی پس از reorg.

### ۴.۸ Python/Rust boundary و توسعه‌پذیری

Degenbot از Python برای API/driver و از Rust برای هسته استفاده می‌کند. این الگو زمانی مفید است که Python واقعاً سرعت توسعه یا تجربه کاربری را بهتر کند و انتقال داده از مرز FFI هزینه قابل قبولی داشته باشد.

برای `mev-scout`، Rust-native بودن Hot Path و Core حفظ شود. افزودن Python صرفاً برای orchestration یا ML آینده باید با سنجش serialization، ownership، latency و complexity انجام شود؛ نه به‌عنوان وابستگی اجباری هسته.

---

## ۵. معماری هدف پیشنهادی برای mev-scout

این معماری از درس‌های Degenbot الهام می‌گیرد، اما جایگاه Explorer فعال و REVM موجود در مسیر خودمان را حفظ می‌کند.

```mermaid
flowchart TB
  CHAIN[Chain RPC / Own Node] --> EX[Explorer & Discovery]
  CHAIN --> ING[Reorg-aware Ingestion]
  EX --> REG[Canonical Pool Registry]
  ING --> EV[Normalized Event Log]
  EV --> UPD[Pool State Updater]
  REG --> UPD
  UPD --> SNAP[Versioned State Snapshots]
  SNAP --> GRAPH[Token-Pool Graph]
  GRAPH --> PATH[Pathfinder / Top-K Paths]
  PATH --> SOLVER[Family-aware Solver]
  SNAP --> SOLVER
  SOLVER --> CAND[Opportunity Candidates]
  CAND --> EVM[REVM Transaction Simulation]
  SNAP --> EVM
  EVM --> GATE[Parity / Risk / Profit Gate]
  GATE --> EXEC[Execution Adapter]
  EXEC --> SUB[Nonce + Fee + Sign + Relay]
  SUB --> MON[Receipt / Inclusion / Reorg Monitor]
  MON --> OBS[Telemetry + Replay Artifacts]
  GATE --> OBS
  UPD --> OBS
  EX --> OBS
```

### مرزهای مسئولیت پیشنهادی

| بخش | مسئولیت | نباید مسئول چه چیزی باشد؟ |
|---|---|---|
| Explorer | یافتن Factory/Pool/Pair/PoolId و سرنخ‌های جدید از منابع on-chain و off-chain | محاسبه سود نهایی یا اجرای معامله |
| Canonical Pool Registry | هویت یکتا، نوع Family، نسخه، قابلیت‌ها، وضعیت کشف/تأیید و منبع شواهد | نگهداری منطق RPC Provider |
| Ingestion | دریافت قابل حسابرسی Eventها با checkpoint و reorg handling | تصمیم‌گیری درباره مسیر آربیتراژ |
| Pool State Updater | تبدیل Event/Read به Snapshot معتبر و نسخه‌دار | جست‌وجوی مسیر یا ارسال تراکنش |
| Pool Adapter | Quote/Swap math/Family-specific validation | مدیریت relay یا nonce |
| Pathfinder | ساخت مسیرهای Token/Pool با pruning و بودجه محاسباتی | پیاده‌سازی فرمول AMM |
| Solver | یافتن مقدار/پارامتر بهینه یا bounded برای یک مسیر | فرض‌کردن معتبر بودن Snapshot یا اجرای موفق EVM |
| REVM Simulator | اجرای تراکنش کامل با context مشخص و ثبت نتیجه | انتخاب استراتژی یا قیمت‌گذاری Relay |
| Opportunity Gate | محاسبه Net PnL و اعمال حاشیه ریسک/هزینه | تغییر State زنجیره |
| Submission | ساخت و ارسال امن تراکنش، Nonce/Fee/Relay/Monitoring | تعیین اینکه فرصت از نظر ریاضی وجود دارد |

---

## ۶. قراردادهای داده‌ای که باید در mev-scout شفاف شوند

این مدل‌ها نمونه طراحی پیشنهادی‌اند؛ الزاماً نباید با همین نام یا شکل پیاده‌سازی شوند.

### ۶.۱ شناسه یکتای Pool

حداقل مؤلفه‌های هویتی که باید بررسی شوند:

- `chain_id`
- `protocol_id` یا `dex_id`
- `pool_family` و `protocol_version`
- `pool_address` در صورت وجود
- `pool_id` یا شناسه اختصاصی برای V4/Balancer/مدل‌های مشابه
- `factory_or_manager` در صورت نیاز به رفع ابهام

کلید نهایی باید بر اساس semantics هر Family تعریف شود. ممکن است برای یک Family آدرس Pool کافی باشد، اما برای Family دیگر PoolId/PoolKey لازم باشد. **نباید همه Poolها را به یک `address` تقلیل دهیم.**

### ۶.۲ State Snapshot

هر Snapshot بهتر است حداقل این اطلاعات را داشته باشد:

- هویت canonical Pool
- `block_number` و `block_hash`
- زمان/منبع دریافت State و نوع روش (Event-derived یا direct read)
- مقادیر Family-specific لازم برای quote
- نسخه schema و نسخه decoder/updater
- وضعیت completeness/validation

### ۶.۳ Quote و Simulation Result

Quote باید مشخص کند روی کدام Snapshot، با چه مقدار ورودی، tokenها، fee model و محدودیت‌هایی محاسبه شده است. خروجی Simulation نیز باید context بلاک، transaction parameters، gas، status، revert data، balance/state deltas و علت رد را نگه دارد.

### ۶.۴ Opportunity Evidence

هر فرصت باید مسیر دقیق Poolها، Snapshot هر Pool، روش Solver، نوع تضمین نتیجه، ورودی/خروجی Quote، نتیجه REVM، تخمین هزینه و علت پذیرش/رد را همراه داشته باشد. نتیجه‌ای که فقط `estimated_profit` دارد برای Audit و replay کافی نیست.

---

## ۷. الگوی تست و Parity Gate پیشنهادی

مهم‌ترین درس Degenbot این است که تست ریاضی محلی باید با رفتار قرارداد واقعی مقایسه شود؛ Unit Test به‌تنهایی کافی نیست.

| سطح تست | چه چیزی را بررسی می‌کند؟ | مثال برای mev-scout | شرط عبور |
|---|---|---|---|
| Unit | فرمول‌های کوچک و edge caseها | fee، rounding، reserve update، tick math | نتیجه دقیقاً مطابق بردارهای آزمون |
| Property / Fuzz | invariantها و ورودی‌های مرزی | عدم ایجاد خروجی منفی/overflow غیرمجاز، monotonicity در دامنه معتبر | هیچ invariant نقض نشود |
| Golden | بردارهای ثابت و قابل بازتولید | Pool State + Swap Input + Expected Output | اختلاف صفر یا تلورانس صریح و مستند |
| Differential / On-chain | مقایسه محاسبه محلی با قرارداد | call به قرارداد واقعی روی fork یا RPC معتبر | اختلاف داخل تلورانس تعریف‌شده |
| EVM Integration | کل مسیر transaction/executor/flash loan | REVM با state و قراردادهای واقعی | status، balance delta و revert semantics درست باشد |
| Block Replay | بازسازی فرصت از داده ثبت‌شده | replay یک بازه Block و Eventها | نتیجه deterministic یا اختلاف قابل توضیح |
| Shadow Live | مقایسه بدون ارسال تراکنش | Live candidate مقابل نتیجه بعدی زنجیره | نرخ خطا و علت اختلاف قابل اندازه‌گیری باشد |

### حداقل Golden Fixture برای هر Family

برای هر Pool نمونه، این داده‌ها ذخیره شوند:

1. Chain و Block Hash.
2. شناسه کامل Pool و Family/Version.
3. State خام یا روش دقیق بازسازی آن.
4. Token decimals و fee parameters.
5. Exact input یا exact output.
6. Expected amount و rounding rule.
7. نتیجه قرارداد روی fork یا call معتبر.
8. نسخه کد/decoder که Fixture با آن ساخته شده است.

**قانون انتشار:** هیچ تغییر در Math، State Decoder یا Solver نباید صرفاً با موفقیت Unit Test وارد مسیر Live شود. حداقل Golden و Differential Test مربوط به Family باید پاس شود؛ تغییرات EVM transaction نیز باید از Integration/Replay Gate عبور کنند.

---

## ۸. ریسک‌ها و الگوهایی که نباید کورکورانه کپی شوند

| مورد | چرا کپی مستقیم خطرناک است؟ | مسیر درست |
|---|---|---|
| جایگزینی REVM با evm2 | Degenbot تصمیم خاص خود را گرفته؛ سازگاری، performance و هزینه مهاجرت در mev-scout متفاوت است | فعلاً REVM؛ benchmark مقایسه‌ای فقط در صورت bottleneck واقعی |
| ادعای Solver عمومی و Optimal برای همه AMMها | تابع سود و فضای جست‌وجو در Familyها متفاوت است؛ فرض‌های ریاضی ممکن است برقرار نباشند | Solver Family-aware و نتیجه Candidate/Bounded/Certified |
| تبدیل Pool identity به address | V4/Balancer و مدل‌های مشابه ممکن است شناسه غیردرآدرس یا ترکیبی داشته باشند | Composite Pool Key و Adapter اختصاصی Family |
| تلقی Pathfinding به‌عنوان Explorer | مسیر‌یابی روی Poolهای شناخته‌شده با کشف جامع Poolهای تازه متفاوت است | Explorer فعال مستقل بماند؛ Registry مرز اتصال باشد |
| فرض اینکه Aave integration یعنی Liquidation Bot کامل | Market updater و position/event projection با Searcher/Executor کامل یکی نیستند | قابلیت را به‌عنوان زیرساخت داده ارزیابی کنیم، نه اثبات استراتژی انتهابه‌انتها |
| افزایش بی‌قید concurrency | RPC rate limit، contention، stale state و backpressure می‌تواند latency و صحت را بدتر کند | Worker Budget، queue limits، deadline و telemetry |
| اعتماد به نتیجه مثبت Quote | گاز، Flash Loan fee، executor، approval، revert و مسیر ارسال در Quote لحاظ نمی‌شوند | REVM + Net PnL + risk margin قبل از Submission |
| پیشروی watermark پس از اسکن ناقص | داده ازدست‌رفته ممکن است هرگز دوباره دریافت نشود | checkpoint تراکنشی و `Complete/Partial/Failed` |

---

## ۹. نقشه اجرای پیشنهادی

### فاز صفر — تثبیت قراردادها و خط مبنا

- فهرست Familyهای پشتیبانی‌شده در mev-scout و کیفیت State/Quote هرکدام ثبت شود.
- تعریف فعلی Pool identity و نقاطی که PoolId/PoolKey از دست می‌رود بررسی شود.
- رفتار خطای `getLogs`، truncation، pagination و watermark با تست بازتولید شود.
- شاخص‌های خط مبنا ثبت شوند: نرخ Poolهای معتبر، Event gap، درصد Stateهای stale، زمان Pathfinding، زمان REVM و نرخ parity.

**خروجی فاز:** سند قراردادها، تست‌های بازتولید باگ و تصمیم‌های ثبت‌شده.

### فاز یک — هویت و صحت داده

- Composite Pool Key و migration سازگار با داده‌های قدیمی طراحی شود.
- Canonical Registry از رتبه‌بندی/ترتیب کشف جدا شود؛ حذف یا غیرفعال‌سازی Poolهای خارج از رتبه باید معنای مشخص داشته باشد.
- Ingestion دارای checkpoint قابل rollback و reorg reconciliation شود.
- ناقص بودن اسکن به‌صورت صریح به Live اعلام شود؛ State ناقص وارد مسیر حساس نشود.

**شرط پذیرش:** هیچ Batch ناقص یا ناموفق باعث جلو رفتن watermark نشود؛ Event replay idempotent باشد؛ reorg آزمایشی State را درست بازسازی کند.

### فاز دو — AMM Core و Pathfinding

- Pool Adapterها و pure quote functionها از I/O جدا شوند.
- برای V2 ابتدا Golden و Differential Parity کامل شود؛ سپس به Familyهای بعدی گسترش یابد.
- Pathfinding با limit/pruning/Top-K و بودجه محاسباتی مشخص توسعه یابد.
- هر مسیر به Snapshotهای نسخه‌دار متصل باشد.
- Solver خروجی همراه با روش، دامنه و سطح اعتبار منتشر کند.

**شرط پذیرش:** یک فرصت قابل replay از Block مشخص، با Quote و State یکسان نتیجه قابل تکرار بدهد.

### فاز سه — Transaction Simulation و Opportunity Gate

- ورودی REVM استاندارد و قابل بازسازی شود.
- State/Code/Storage cache و prefetch با Block/State identity ایمن شود.
- خروجی Simulation شامل Revert/Gas/State Diff و evidence باشد.
- Net PnL شامل gas، fee، flash-loan cost، slippage و حاشیه ریسک محاسبه شود.
- مسیرهای نامطمئن/unsupported به‌جای خوش‌بینی رد شوند.

**شرط پذیرش:** Golden transaction fixtures روی fork/REVM قابل بازتولید باشند و اختلاف‌ها علت‌یابی شوند.

### فاز چهار — Live Execution و عملیات

- Execution Adapter مستقل از Solver/Strategy باشد.
- Nonce leasing، fee policy، signing، dispatcher، relay و receipt monitor تفکیک شوند.
- replacement، timeout، reorg و failed inclusion به‌صورت state machine مدل شوند.
- Shadow mode قبل از فعال‌سازی ارسال واقعی اجرا شود.
- Telemetry و Run Artifacts برای هر opportunity و هر submission ذخیره شود.

**شرط پذیرش:** یک چرخه کامل از Candidate تا Included/Failed قابل trace و replay باشد.

---

## ۱۰. چک‌لیست مهندسی برای Pull Requestهای آینده

### Pool / State / Ingestion
- [ ] Pool identity شامل تمام شناسه‌های لازم برای Family است.
- [ ] Snapshot به Block Hash و نسخه schema متصل است.
- [ ] خطای RPC یا truncation به‌عنوان اسکن موفق خالی ثبت نمی‌شود.
- [ ] watermark فقط پس از تکمیل و commit موفق جلو می‌رود.
- [ ] ingestion و state update در برابر replay idempotent هستند.
- [ ] reorg rollback/rebuild تست شده است.

### AMM Math / Solver / Pathfinding
- [ ] Math از RPC/DB جدا و deterministic است.
- [ ] rounding و integer precision مستند است.
- [ ] محدودیت‌های Family و Hookها مشخص است.
- [ ] نتیجه Solver سطح اعتبار و دامنه جست‌وجو را اعلام می‌کند.
- [ ] Pathfinding سقف منابع و pruning دارد.
- [ ] مسیر به Pool ID و State Snapshot دقیق ارجاع می‌دهد.

### Simulation / Execution
- [ ] Simulation Context و Block مشخص است.
- [ ] Revert، Gas و Balance/State Delta ثبت می‌شود.
- [ ] Net PnL همه هزینه‌های مرتبط را پوشش می‌دهد.
- [ ] Nonce و replacement race در Submission مدیریت شده است.
- [ ] نتیجه ارسال با receipt و وضعیت canonical chain تطبیق داده می‌شود.

### Tests / Observability
- [ ] Unit/Property/Golden تست مناسب اضافه شده است.
- [ ] Differential یا fork parity برای منطق حساس وجود دارد.
- [ ] Run artifact برای replay قابل استفاده است.
- [ ] علت رد فرصت‌ها و خطاهای هر مرحله قابل مشاهده است.
- [ ] Latency، queue depth، RPC error و state freshness اندازه‌گیری می‌شوند.

---

## ۱۱. تصمیم‌های پیشنهادی برای ثبت به‌شکل ADR در mev-scout

| ADR پیشنهادی | پرسش معماری | تصمیمی که باید ثبت شود |
|---|---|---|
| ADR: Canonical Pool Identity | هویت Pool در هر Family از چه فیلدهایی تشکیل می‌شود؟ | Composite key و migration policy |
| ADR: Ingestion Completeness & Reorg | چه زمانی یک بازه اسکن‌شده Complete محسوب می‌شود؟ | checkpoint، error taxonomy، rollback و recovery |
| ADR: Pool State Snapshot Contract | State معتبر و قابل استفاده برای Quote چه مشخصاتی دارد؟ | block anchoring، provenance و schema version |
| ADR: AMM Simulation Interface | Pool Adapter چه قرارداد مشترکی ارائه می‌کند؟ | quote API، error model، supported features |
| ADR: Solver Result Semantics | چه زمانی Candidate/Bounded/Certified اعلام می‌شود؟ | فرض‌ها، bounds و refusal rules |
| ADR: Simulation Parity Gate | چه تستی برای اجازه ورود تغییر به Live لازم است؟ | golden, differential, fork و replay gates |
| ADR: Execution Lifecycle | مالکیت Nonce/Replacement/Relay/Receipt کجاست؟ | lifecycle، state machine و retry policy |

---

## ۱۲. نتیجه نهایی

Degenbot برای `mev-scout` یک **مرجع مهندسی انتخابی** است، نه Blueprintی که باید کامل کپی شود.

بیشترین ارزش قابل انتقال از آن عبارت است از:

1. تفکیک Pool State، AMM Math، Solver و Pathfinding.
2. شبیه‌سازی pure و deterministic روی Snapshotهای مشخص.
3. Solverهای Family-aware و پرهیز از ادعای Optimality بدون اثبات.
4. Simulation تراکنش مستقل از Strategy و Submission.
5. Parity Gate میان Math محلی و قرارداد واقعی.
6. Submission به‌عنوان lifecycle مستقل، همراه با Nonce و Monitoring.
7. Telemetry و Replay Artifact برای ممیزی فرصت و خطا.

در مقابل، باید مزیت‌های فعلی معماری خودمان حفظ شود: **Explorer فعال و گسترده، تمرکز بر کشف Poolهای جدید، Rust/Alloy، و REVM به‌عنوان موتور Simulation فعلی.** انتقال به `evm2` یا کپی کامل ساختار Crateهای Degenbot توجیه نشده است.

### اولویت نهایی

اگر فقط سه کار از این سند به چرخه توسعه بعدی منتقل شوند، پیشنهاد من به‌ترتیب این است:

1. **Canonical Pool Identity + Ingestion/Reorg correctness** — چون کیفیت کل سیستم به صحت داده وابسته است.
2. **Pure Pool State/Quote + Golden/On-chain Parity** — چون هسته ریاضی باید قابل اعتماد و قابل replay باشد.
3. **Solver/Pathfinder contracts + REVM opportunity gate** — چون تنها بعد از دو مورد اول می‌توان فرصت‌ها را با اطمینان ارزیابی کرد.

---

## منابع اصلی بررسی

- [Degenbot — README](https://github.com/BowTiedDevil/degenbot/blob/main/README.md)
- [Rust Workspace Manifest](https://github.com/BowTiedDevil/degenbot/blob/main/rust/Cargo.toml)
- [Capabilities Map](https://github.com/BowTiedDevil/degenbot/blob/main/docs/capabilities.md)
- [ADR-091 — Retire REVM Completely](https://github.com/BowTiedDevil/degenbot/blob/main/docs/adr/ADR-091-retire-revm-completely.md)
- [ADR-098 — Executor-agnostic Production Execution](https://github.com/BowTiedDevil/degenbot/blob/main/docs/adr/ADR-098-executor-agnostic-production-execution.md)
- [ADR-108 — Bound / Certified Search Scope](https://github.com/BowTiedDevil/degenbot/blob/main/docs/adr/ADR-108-bound-certified-search-scope.md) — در زمان بررسی دارای وضعیت `proposed`
- [Parity Gate](https://github.com/BowTiedDevil/degenbot/blob/main/docs/architecture/parity-gate.md)
- [Golden On-chain Parity](https://github.com/BowTiedDevil/degenbot/blob/main/docs/architecture/golden-onchain-parity.md)
- [Simulation Crate Source](https://github.com/BowTiedDevil/degenbot/tree/main/rust/crates/engine/degenbot-simulation/src)
- [Pools Crate Source](https://github.com/BowTiedDevil/degenbot/tree/main/rust/crates/foundation/degenbot-pools/src)
- [Bot Crate Source](https://github.com/BowTiedDevil/degenbot/tree/main/rust/crates/engine/degenbot-bot/src)

**یادداشت نگهداری:** چون لینک‌های `main` شناورند، هنگام تبدیل هر پیشنهاد به تسک یا ADR باید فایل و commit جاری Degenbot دوباره بررسی شود. این سند وضعیت مشاهده‌شده در زمان بررسی را ثبت می‌کند، نه تضمین وضعیت بعدی مخزن.
