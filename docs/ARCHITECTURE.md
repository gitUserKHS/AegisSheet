# AegisSheet 아키텍처

이 문서는 코드를 고치기 전에 지켜야 할 구조를 정리합니다. 크레이트와 의존 방향, `.aegis` 파일 구조, 신뢰 경계(외부 입력·AI·암호화)와 각 경계의 한도를 설명합니다. AegisSheet 2.0부터 모든 코드는 Rust(`crates/`)입니다. C++ 1.x에서 옮긴 과정과 달라진 동작은 [RUST_MIGRATION.md](RUST_MIGRATION.md)에 있습니다.

## 1. 크레이트와 의존 방향

의존은 한 방향으로만 흐릅니다. 아래 크레이트는 위 크레이트를 알지 못합니다.

```
aegis-core ──► aegis-security ──► aegis-io ──► aegis-mcp ──► aegis-gui
                                          └──────────────► aegis-cli
aegis-core + aegis-stem ──► aegis-stem-fns (STEM 함수 패키지)
```

| 크레이트 | 역할 | 허용되는 의존 |
|---|---|---|
| `aegis-stem` | 수치 해석: 식 파서·기호 미분, ODE·PDE, 선형대수, Monte Carlo, 금융공학, 최적화·선형계획, 회귀, 민감도, 트러스 FEM | 표준 라이브러리만 |
| `aegis-core` | 값(Decimal128, SI·ISO 4217 단위, 날짜), 수식 파서·평가기(동적 배열, LET·LAMBDA, 이름, 구조적 참조), 함수, 통합 문서와 재계산, 서식 모델(`present`), 구조 편집, 버전 관리(해시 체인 커밋·draft·시나리오·3-way 병합), SQL, tidy, 프로파일, 수식 X-Ray, 정규식, 열 계약, 환율표, 최적화기, 피벗·입력 매크로, 자동 채우기, WASM 샌드박스 | 표준 라이브러리만 |
| `aegis-security` | AES-256-GCM 열 암호화·키 저장소(PBKDF2-HMAC-SHA256), PII 탐지, 무신뢰 입력 검사, 원자적 파일 쓰기, 코드 페이지 변환 | core + 운영체제 암호 라이브러리(Windows CNG `bcrypt.dll`, Linux·macOS는 실행 시 `libcrypto`를 `dlopen`) |
| `aegis-io` | `.aegis` v2·v3, xlsx/xlsm(서식·조건부 서식·메모·차트·피벗·VBA 보존), CSV, JSONL, 감사 기록 내보내기, DEFLATE·ZIP·XML | security + core |
| `aegis-mcp` | MCP 서버: JSON-RPC 2.0, stdio·named pipe·Unix 소켓, 게이트키퍼(권한 토큰·감사 로그·마스킹·검토용 draft) | io + security + core |
| `aegis-cli` | `aegis` 명령 | 위 라이브러리 |
| `aegis-gui` | Windows 데스크톱 앱(Direct2D/DirectWrite, Win32) | 위 라이브러리 + Microsoft `windows` 크레이트(0.58) |
| `aegis-db` | Access 방식 데이터베이스 패키지(SQL 엔진, `.accdb/.mdb`·SQLite 파일) | core + `rusqlite`(SQLite 포함), `jetdb` |
| `aegis-stata` | Stata 문법 통계 패키지 | core·stem·io + `dta`, `regex` |
| `aegis-matlab` | MATLAB 문법 행렬 언어 패키지 | core·stem + `rustfft`, `num-complex`, `regex` |

규칙:

- 코어(`aegis-core`·`stem`·`security`·`io`)는 외부 크레이트를 쓰지 않습니다. 외부 크레이트는 표에 적은 패키지 크레이트와 `aegis-packages`(`ed25519-dalek`)·GUI(`windows`)에만 두고, 라이선스는 `THIRD_PARTY_NOTICES.md`에 모읍니다.
- 스크립트·쿼리 엔진은 통합 문서를 직접 고치지 않고 변경 묶음(`aegis_core::changes`)을 돌려줍니다. 파일 접근은 CLI만 허용합니다.
- 암호화·키 유도·난수는 직접 구현하지 않고 운영체제 라이브러리를 부릅니다. 라이브러리가 없으면 암호화가 실패합니다(평문으로 대신 저장하지 않음).
- 금액·정밀 수치는 Decimal128 경로를 유지합니다. `00123`, `1-2` 같은 입력은 문자열로 보존하고 숫자·날짜로 임의 변환하지 않습니다.
- 최소 Rust 버전 1.87, `cargo clippy -D warnings`와 `cargo fmt`(`rustfmt.toml`, 줄 폭 160)를 통과해야 합니다.

### 실행 파일

릴리스는 1.x 설치본의 바로 가기·파일 연결·자동 업데이트가 그대로 이어지도록 실행 파일을 1.x 이름으로 포장합니다.

| 빌드 이름 | 설치 이름 | 설명 |
|---|---|---|
| `aegis-gui.exe` | `aegis_gui.exe` | 데스크톱 앱. `AegisSheet.bat`로도 실행. `--smoke-test`(숨은 창), `--snapshot 그림.png [파일] [--dark] [--width=N] [--show=부분]` |
| `aegis.exe` | `aegis_cli.exe` | 명령줄 도구(`aegis help`): 수식 계산, 변환, 암호화, PII, 감사, 열 계약, 최적화, 벤치마크, 브랜치·diff·병합, SQL, tidy, 프로파일, X-Ray, WASM |
| `aegis-mcp.exe` | `aegis_mcp_server.exe` | MCP 서버. `--stdio`, `--pipe 이름`, 실행 중인 창에 연결하는 `--connect-live <pid>` |

## 2. 런타임 데이터 흐름

1. **입력**: GUI, CLI, MCP 요청, 파일(`.aegis`/`.xlsx`/`.xlsm`/`.csv`/`.jsonl`/`.wasm`).
2. **검증**: 파일은 `aegis-security`·`aegis-io`의 한도 검사를 먼저 통과해야 합니다. AI 요청은 게이트키퍼가 토큰 권한을 확인한 뒤 검토용 draft 브랜치에 둡니다.
3. **적용**: `Workbook::set`이 열 스키마(형식·단위·계약)를 검사하고 값을 씁니다.
4. **재계산**: 수식을 의존성 순서로 계산합니다(동적 배열 스필, 순환 검출 포함). 수식 글자에 드러나지 않는 셀을 읽는 함수(`INDIRECT`, `DB.SUM("Orders", …)` 등)는 읽은 영역을 `Evaluator::note_dynamic`으로 알려야 순서, 영향 분석, 비밀 추적(4.3)에 들어갑니다. 읽는 영역은 값에 따라 달라지지 않게 오류로 끝나기 전에 알립니다. GUI의 편집은 `User` 커밋으로 남고 실행 취소 스택에 들어갑니다.
5. **출력**: 화면, `.aegis`/`.xlsx`/`.xlsm`/`.csv` 저장, MCP 응답. 잠긴 암호화 열은 어느 출력에서도 평문으로 나가지 않습니다.

## 3. `.aegis` 파일 구조

**v3 (기본 저장 형식)**: ZIP 컨테이너입니다. 항목은 `mimetype`(`application/vnd.aegissheet+zip`), `workbook.json`(아래 JSON에서 각 시트의 `columns`와 최상위 `commits`를 뺀 것, `version: 3`, 시트마다 `"columns_part": "sheets/<n>.json"`), `sheets/<n>.json`(그 시트의 `columns` 배열), `history.json`(`commits` 배열)입니다. 읽을 때는 xlsx와 같은 무신뢰 ZIP 검사(중앙 디렉터리 대조, 경로 이탈·겹침 거부, 압축률 2000:1, 압축 해제 총량 16 GiB)를 거친 뒤 각 부분을 아래 v2 구조로 합쳐 같은 검증 로더로 엽니다. 부분 하나는 최대 2 GiB, 파일은 4 GiB 미만(ZIP32)입니다. `read_aegis_json_text`는 합친 JSON을 돌려줍니다(도구·테스트용).

**v2**: UTF-8 JSON 문서 하나입니다(`aegis convert ... --v2`로 계속 쓸 수 있음). 무손실 숫자 저장 + 열별 암호화 ID. 알 수 없는 키는 무시하고 없는 키는 기본값을 쓰므로, 키를 추가해도 이전 파일을 계속 읽을 수 있습니다. 로드맵에서 추가된 키: 최상위 `names`(`[{name, formula, comment}]`), 시트의 `hidden_rows`, `hidden_cols`, `notes`, `links`(`[["A1", "텍스트"]]`, 링크는 http/https/mailto만 읽음).

```jsonc
{
  "format": "AegisSheet-v1",
  "version": 2,
  "code_name": "ThisWorkbook",            // 선택: .xlsm 왕복용
  "vba_project": "<hex>",                 // 선택: vbaProject.bin 원본 바이트
  "key_metadata": [                       // 키 자체는 저장하지 않음
    { "key_id": "hr-key", "salt": "<hex>", "iterations": 600000,
      "verifier": { "nonce": "<hex>", "ct": "<hex>", "tag": "<hex>" } }
  ],
  "sheets": [{
    "name": "Sales", "max_row": 12, "frozen_rows": 1, "frozen_cols": 0, "code_name": "Sheet1",
    "columns": [{
      "name": "Revenue", "type": "Decimal128", "unit": "KRW", "width_px": 120,
      "encrypted": false, "key_id": "", "enc_uid": "",
      "not_null": true, "unique": false, "regex": "\\d+", "min": "0", "max": "1000000",   // 선택: 데이터 계약
      "values":   [[row, "저장 문자열", "text" | "error"?]],   // 무손실 문자열 표현
      "formulas": [[row, "=SUM(B2:B9)"]],
      "encrypted_blobs": [[row, "<nonce hex>", "<ciphertext hex>", "<tag hex>"]]
    }],
    "styles": [[row, col, { "b": true, "fc": 16711680, "bg": 16774348, "al": 2, "nf": "#,##0", "wrap": true, "borders": 15 }]],
    "cond_rules": [{ "from": "B2", "to": "B9", "kind": 0, "criterion": ">=1000", "style": { } }],
    "validations": [{ "from": "D2", "to": "D40", "spec": "서울,부산,인천" }],
    "row_heights": [[row, px]],
    "merges": [["A1", "C1"]],
    "filter": { "header_row": 0, "c0": 0, "c1": 4, "last_row": 9, "closed": true, "criteria": [[col, "조건"]], "held": [[col, { }]] },
    "charts": [{ "type": 0, "title": "", "from": "A1", "to": "B9", "anchor": "D2", "w": 480, "h": 300 }],
    "pivots": [ ], "cell_macros": [ ]
  }],
  "fx": {                                  // 선택: 환율 표 (환율은 Decimal128 문자열)
    "valuation_date": "2026-01-31",
    "rates": [{ "date": "2026-01-31", "base": "USD", "quote": "KRW", "rate": "1350.25" }]
  },
  "commits": [{ "id": 1, "hash": "…", "parent_id": 0, "branch": "main", "author": "human",
                "actor_type": "human", "message": "", "timestamp_ms": 0,
                "changes": [{ "sheet": "Sales", "cell": "B2", "be": true, "bf": false, "br": "이전", "ae": true, "af": false, "ar": "이후" }] }]
}
```

- **값**: `values`의 두 번째 항목은 무손실 문자열입니다(부동소수점 왕복 표기, Decimal128 원문, 단위 포함). 세 번째 항목 `"text"`는 숫자처럼 보이지만 문자열로 입력된 값(`00123`), `"error"`는 오류 리터럴을 뜻합니다.
- **암호화 열**: `encrypted_blobs`에 AES-256-GCM 결과만 저장합니다. AAD v2는 `"AEGIS-AAD-v2|" + enc_uid + "|" + key_id`이고, `enc_uid`는 열 이동·이름 변경에도 바뀌지 않는 열 ID입니다. `enc_uid`가 빈 열은 이전(v1) AAD로 쓰인 열이며, 키를 잠금 해제하면 v2로 다시 암호화됩니다. 제목 셀을 읽을 수 있게 둔 열은 `enc_title: {"row": 0, "text": "주민등록번호"}`를 함께 저장합니다. 그 셀의 암호문도 그대로 쓰므로 이 키를 모르는 이전 버전에서는 `****`로 보이고, 키를 풀면 제목이 나옵니다. 셀 내용이 `text`와 다르면 제목으로 보지 않고 가립니다(`Sheet::is_encrypted_cell`). 숫자나 날짜처럼 생긴 텍스트는 앞에 `'`를 붙여 암호화해 풀었을 때 숫자로 바뀌지 않습니다.
- **차트**: `charts` 항목에 필요할 때만 `sheet`(데이터가 있는 다른 시트), `skip`(그리지 않을 열, `switch_rc`면 행), `title_row`·`title_col`, `colors`, `legend_pos`를 씁니다. 이전 버전은 이 키를 무시하고 범위 전체를 기본 색으로 그립니다.
- **차트의 선과 축**: 분산형·꺾은선형 계열을 따로 그릴 때 `marks`(계열마다 0 종류대로, 1 점, 2 선, 3 둘 다), 축 제목이 있을 때 `x_title`·`y_title`을 씁니다. 이전 버전은 무시합니다.
- **아이콘 집합**: `cond_rules`가 아니라 `icon_rules`에 따로 씁니다. 이 종류를 모르는 이전 버전이 다른 규칙으로 잘못 칠하지 않게 하기 위해서입니다. `place`는 모든 규칙 가운데 이 규칙의 순서입니다. 이 키가 없는 2.5.3까지의 파일에서는 다른 규칙 뒤에 둡니다.
- **반복 계산** (`aegis-core/src/iterate.rs`): 통합 문서의 `iterative_calculation: {"on", "count", "delta"}`에 저장합니다. 이전 버전은 이 키를 보관만 하고 순환 수식에 `#CYCLE!`를 보입니다.
- **입력한 글자 읽기**: `Sheet::as_entered`는 사람이 입력하거나 다른 프로그램에서 붙여 넣은 `1,000`·`12:30`·`2026/1/5`를 숫자·시각·날짜로 바꿉니다. 질의가 쓰는 값과 저장된 초안은 `as_typed`만 거치므로 글자가 그대로 남습니다.
- **피벗**: 그룹 하나·값 하나인 피벗은 모든 버전이 아는 `pivots`에, 필드가 여럿인 피벗은 `pivot_tables`에 씁니다. 이전 버전에서는 뒤의 것이 값만 있는 셀로 보입니다.
- **조건부 서식의 눈금**: 데이터 막대·색조의 시작·중간·끝이 최소·50번째 백분위·최대가 아니면 `low_at`·`mid_at`·`high_at`에 `"min"`, `"max"`, `["num"|"percent"|"percentile", 값]`을 씁니다.
- **변경 기록**: 암호화 열의 커밋은 이전·이후 값을 비운(redact) 채 저장합니다. 열을 암호화하면 그 열의 기존 기록도 지우며, 그 기록에는 해시도 남기지 않습니다(급여·주민등록번호처럼 경우의 수가 작은 값은 평문 해시로 되찾을 수 있기 때문). 암호화된 뒤의 편집에는 암호문의 SHA-256(`bhash`/`ahash`, `enc:` 접두사)만 남고, 읽을 때 `enc:`가 아닌 해시는 버립니다.
- **데이터 계약**: `not_null`·`unique`·`regex`·`min`·`max`는 값이 있을 때만 씁니다. 읽을 때 계약 정의가 손상되었으면(잘못된 정규식 등) 계약만 버리고 데이터는 엽니다.
- **환율 표**: `fx`가 없으면 빈 표입니다. 통화 코드는 ISO 4217 대문자, 환율은 양수 Decimal128 문자열입니다.

### 스키마 계약 파일

`aegis validate-schema`가 읽는 JSON입니다. 열은 머리글 이름(대소문자 무시)으로 맞추며, CSV에서 가져온 시트처럼 머리글이 열 이름에만 있으면 열 이름으로 맞춥니다.

```json
{
  "sheet": "Orders",
  "header_rows": 1,
  "columns": [
    { "name": "order_id", "type": "Text", "not_null": true, "unique": true, "regex": "ORD-\\d{6}" },
    { "name": "amount", "type": "Unit", "unit": "USD", "min": "0", "max": "1000000" },
    { "name": "ordered", "type": "Date", "min": "2020-01-01" }
  ]
}
```

- `type`: `Text`, `Decimal128`, `Int64`, `Double`, `Date`, `Bool`, `Unit`(Decimal128 + `unit` 필수), `Any`
- `not_null`인 계약 열이 데이터에 없으면 모든 행을 격리하지 않고 오류로 끝납니다. 선택 열이 없으면 경고만 냅니다.
- `regex`는 셀에 보이는 텍스트를 검사합니다. 텍스트로 저장된 숫자 앞의 `'`는 검사와 메시지에 들어가지 않습니다. CSV는 계약의 형식으로 읽으므로, 형식이 섞인 열도 맞는 값은 그 형식으로 읽고 틀린 값만 위반으로 셉니다.
- 수식 셀은 현재 계산 결과로 검사하고, 격리 시트에는 수식 문자열을 그대로 남깁니다. 암호화된 열은 복호화하지 않고 검사에서 빼며 격리 시트에는 `****`로 씁니다.

## 4. 신뢰 경계

### 4.1 외부 파일·데이터 (무신뢰 입력)

모든 파서는 직접 구현했으므로 크기와 깊이를 명시적으로 제한하고, 한도를 넘으면 오류를 돌려줍니다(패닉으로 끝나지 않음).

| 입력 | 위치 | 한도·방어 |
|---|---|---|
| ZIP 컨테이너 | `aegis-io::zip` | 중앙 디렉터리 기준 검사, 경로 이탈(`../`, 절대 경로) 거부, 항목 수·전체 해제 크기·압축률 상한(`ZipLimits`), CRC 검사 |
| `.aegis` v3 | `aegis-io::aegis` | 부분 하나 2 GiB 미만, 전체 해제 16 GiB 이하 |
| XML 부분 | `aegis-io::xml` | DTD·외부 엔티티 거부(XXE·Billion Laughs), 엄격한 UTF-8 |
| JSON (MCP 요청, `.aegis`) | `aegis-core::json` | 엄격한 UTF-8, 중첩 깊이 상한, MCP 요청 한 건 8 MiB |
| CSV | `aegis-io::csv` | UTF-8 BOM 제거, UTF-8이 아니면 시스템 코드 페이지에서 변환, 수식처럼 보이는 필드는 텍스트로 저장하고 CSV로 내보낼 때 `'`로 무력화 |
| 정규식 (열 계약) | `aegis-core::regex` | 역추적 없는 NFA(입력 길이에 선형), 패턴 2,000바이트, 중첩 64단계, `{n,m}` 1,000 이하, 상태 20,000개 |
| SQL | `aegis-core::sql` (그 밖의 문법은 `aegis-db`의 SQLite) | WHERE 중첩 64단계, AND/OR 조건 1,000개 |
| JSONL / NDJSON | `aegis-io::jsonl` | 한 줄 4 MiB, 200만 행. 깨진 줄은 건너뜀 |
| WASM | `aegis-core::wasm` (`WasmPolicy`) | 연료 100,000, 메모리 16페이지(1 MiB), 호출 깊이 64, 값 스택 1,024, 가져오기(import) 금지 |
| 키 파생 | `aegis-security::keystore` | 새 키 PBKDF2 600,000회, 파일에 적힌 반복 횟수는 50,000~10,000,000만 받음 |

### 4.2 AI(MCP) 경계

- **전송**: Windows named pipe는 첫 인스턴스 전용·원격 클라이언트 거부로 만들고 현재 사용자만 접근하는 DACL을 붙입니다. Unix 소켓은 본인만 들어갈 수 있는 디렉터리에 0600으로 만들고 연결마다 상대 uid를 확인합니다.
- **권한**: 모든 도구 호출은 `CapabilityToken`(허용 시트, 읽기 전용, 트랜잭션당 셀 수, WASM 허용)을 게이트키퍼가 검사합니다.
- **승인**: AI 변경은 `simulate_proposal`로 연쇄 재계산 영향을 미리 볼 수 있고, 기본적으로 draft 브랜치에 쌓인 뒤 사람이 검토해야 반영됩니다. `--auto-approve`는 독립 서버를 띄우는 사람이 직접 줍니다.
- **라이브 연결**: 데스크톱 앱의 **검토 → AI 에이전트 연결**은 `AegisSheet_Live_<pid>` 파이프를 엽니다. 요청마다 창의 현재 통합 문서를 넘겨받고, 에이전트의 draft는 창으로 돌아와 한 번에 실행 취소할 수 있는 단계가 됩니다. 이 파이프의 토큰은 자동 적용 없이 50셀 상한입니다.
- **감사**: 허용·차단된 모든 호출과 커밋에 주체(`User`/`AI`/`System`), 토큰 ID, 시각, 사유가 SHA-256 해시 체인으로 기록되며 `aegis audit`로 JSON/CSV로 내보냅니다. 암호화 열은 평문 대신 `<ENCRYPTED>`와 해시만 남깁니다.
- **마스킹**: 에이전트에게 돌려주는 값에서 암호화 열은 키가 풀려 있어도 항상 `****`입니다. 데스크톱의 라이브 연결은 모든 키를 잠그고 다시 계산한 사본(`KeyStore::locked_copy`)을 넘기므로 암호화 열을 읽는 수식의 결과도 가려집니다. SQL은 암호화 열을 조건에 쓰지 못합니다.
- **표 이름**: `DB.SUM("Orders", …)`처럼 표를 이름으로 받는 함수도 시트를 읽는 것으로 봅니다. 일부 시트만 허용된 토큰은 허용되지 않은 시트의 이름을 쓸 수 없고, 표 이름을 계산하는 수식은 `INDIRECT`와 똑같이 제한합니다.
- **계산으로 정하는 참조**: `INDIRECT`, `OFFSET`, `A1:INDEX(…)`는 수식 글자만 보고는 읽을 셀을 알 수 없으므로 암호화 열에 닿으면 `#REF!`를 냅니다(키가 풀려 있어도 같습니다). 일부 시트만 허용된 토큰은 `INDIRECT` 수식을 제안하거나, 기존 `INDIRECT` 수식의 주소를 바꾸는 편집을 할 수 없습니다.

### 4.3 암호화 경계

- AES-256-GCM. AAD는 열 고유 ID와 키 ID입니다(v2). 그래서 열·시트 이름을 바꾸거나 행을 옮겨도 열리고, 다른 열로 옮긴 암호문은 열리지 않습니다. 1.x 초기 파일의 v1 AAD(시트·열·행)도 읽습니다. 키는 메모리에만 있고 **데이터 → 모든 키 잠그기**로 지웁니다(그때 실행 취소 기록도 지움).
- 키가 잠긴 열은 GUI·CSV/xlsx 내보내기·SQL·통계·MCP 어디서나 `****`로 가려지거나 제외됩니다(fail-closed).
- **수식 결과**: `=A2`의 결과는 A열과 같은 비밀입니다. `Workbook::secret_results`가 암호화 열을 직접 읽거나 다른 수식을 거쳐 읽는 수식(다른 시트, 이름, 스필, `DB.*`의 표 이름 포함)을 찾습니다. `.aegis`는 그 결과를 `formula_cache`에 넣지 않고, `.xlsx`·CSV·SQLite 내보내기는 `****`로 쓰며(`--include-decrypted` 제외), SQL·DB 쿼리·피벗·Stata·MATLAB은 그 결과가 있는 열을 암호화 열처럼 다룹니다. 키가 잠겨 있으면 `recalc`와 `evaluate`가 그 결과를 `****`로 바꿉니다(`****`의 합은 0이어서 진짜 결과처럼 보이기 때문입니다). 값을 밖으로 내보내는 경로를 새로 만들 때는 `is_encrypted_cell`과 함께 이것도 확인하세요. 사람이 값으로 붙여 넣은 복사본은 추적하지 않습니다.
- 암호는 명령줄 인자로 받지 않습니다(`AEGIS_PASSPHRASE` 또는 `--pass-env 이름`).

### 4.4 사람(GUI) 경계

GUI는 같은 `Workbook` API를 사용하며 추가 권한이 없습니다. 열 형식·단위·계약 검사는 엔진이 모든 입력(GUI·MCP·가져오기)에 적용합니다. 데이터 유효성 검사는 셀 입력에 적용합니다(Excel처럼 붙여넣기와 채우기는 검사하지 않음). 검사기 패널의 SQL 미리 보기는 암호화된 열을 가리고(`mask_encrypted`), KPI 바·통계 프로파일·스마트 아웃라인은 암호화된 열의 통계를 내지 않습니다. 키 암호 변경은 새 키로 다시 암호화하지 못하면 이전 키로 되돌린 뒤 실행 취소 기록을 비웁니다.

## 5. 빌드·검증

| 목적 | 명령 |
|---|---|
| 테스트 | `cargo test --workspace` |
| 정적 검사 | `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --all -- --check` |
| Linux 대상 검사(Windows에서) | `cargo clippy --workspace --all-targets --target x86_64-unknown-linux-gnu -- -D warnings` |
| 릴리스 빌드 | `cargo build --workspace --release` |
| GUI 확인(창 없이) | `target\release\aegis-gui.exe --smoke-test`, `--snapshot shot.png` |

- 릴리스 실행 파일은 C 런타임을 정적으로 넣습니다(`.cargo/config.toml`의 `crt-static`).
- **CI** (`.github/workflows/ci.yml`): 모든 push·PR에서 Windows와 Ubuntu로 서식 검사·clippy·테스트·CLI 확인·파일 변환과 암호화 확인·병합·SQL·MCP 확인을, Windows에서 GUI 스모크 테스트(라이브 MCP 파이프 포함)를 실행합니다.
- **Release** (`.github/workflows/release.yml`): `v*.*.*` 태그를 push하면 테스트와 GUI 스모크 테스트를 통과한 빌드에서 Inno Setup 설치 프로그램(`Setup.exe`)과 포터블 ZIP, SHA-256 체크섬을 만들어 GitHub Release에 올립니다. 수동 실행(workflow_dispatch)은 아티팩트만 만듭니다.

## 6. 기능별 메모

- **AI 제안 Dry-Run·감사 로그**: `simulate_proposal`은 사본에서 편집과 모든 후행 수식을 다시 계산해 Before → After와 변화량을 돌려주고 통합 문서는 바꾸지 않습니다. 감사 CSV에서 `=`, `+`, `@`, 탭, CR, 숫자가 아닌 `-…`로 시작하는 필드는 앞에 `'`를 붙입니다.
- **최적화**: 항상 사본에 먼저 적용하고 모든 수식 결과를 원본과 비교해, 하나라도 다르면 적용하지 않습니다. 휘발성 수식(`TODAY()` 등)과 그 후행 셀은 비교에서 뺍니다.
- **Tidy**: 라벨 열에만 아래로 채우기를 하고, 총계·소계 행으로 열마다 합계를 대조해 다른 열을 `_Digest_`에 남깁니다.
- **JSONL·SQL 바인딩**: 한 줄씩 읽어 중첩 객체를 점 표기(`user.id`)로 펼칩니다. 문자열(`"00123"`)은 변환하지 않습니다. SQL 결과를 시트에 묶으면(`--bind`, **데이터 → SQL 시트 모두 새로 고침**) `.aegis`에 저장됩니다.
- **WASM UDF**: `.aegis`에 모듈 바이너리와 SHA-256, UDF 바인딩을 저장하고, 읽을 때 해시가 하나라도 맞지 않으면 파일을 열지 않습니다.
- **시나리오 브랜치·3-way 병합**: 같은 셀을 다르게 고친 충돌은 해결안이 주어지기 전까지 원본을 바꾸지 않습니다. 암호화 열은 양쪽의 키 ID·열 고유 ID가 같을 때만 병합합니다.
- **필터와 피벗의 제목**: 제목이 열 이름에만 있는 시트(CSV·JSONL 가져오기)의 자동 필터는 `filter`에 `names_as_titles: true`를 저장하고 1행부터 거릅니다. `header_row`는 0으로 남으므로 이 키를 모르는 이전 버전은 예전처럼 1행을 제목으로 봅니다. xlsx로 내보내면 필터가 머리글 행에 붙고, 다시 가져오면 돌아옵니다. 피벗도 `pivots` 항목에 같은 키를 쓰며, 원본 범위(`from`)가 데이터 행에서 시작합니다. 차트는 저장하지 않고 그릴 때 판단합니다. 이 키가 없는 예전 파일은 열 때 `Workbook::adopt_column_titles`가 채웁니다.
- **필터의 범위와 조건** (`aegis-core/src/autofilter.rs`): `filter.last_row`는 마지막 기록의 행입니다. 바로 아래에 합계처럼 기록이 아닌 것이 있으면 `closed: true`이고, 없으면 아래에 이어 쓴 행까지 필터가 늘어납니다. `last_row`가 없는 예전 파일(2.5.1까지)은 예전처럼 제목 아래 모든 행을 거릅니다. xlsx의 `filterColumn`은 목록과 비교 조건이면 `criteria`로 옮기되, 그 조건이 숨기는 행이 파일이 숨긴 행과 같을 때만 그렇게 합니다. 색·상위 10처럼 계산하지 않는 조건과 결과가 다른 조건은 Excel이 쓴 요소 그대로 `held`에 두고, 파일이 숨긴 행은 `hidden_rows`에 남깁니다(이전 버전도 같은 행을 숨깁니다). 조건을 지우면 그 행이 다시 보입니다. 시트에 필터가 여럿이면(표마다 하나) 하나만 시트의 필터가 되고 나머지 조건은 `tables[].held`에 있습니다. 조건이 걸린 필터가 시트에 있으면 Excel처럼 SUBTOTAL(1–11)이 숨긴 행을 모두 뺍니다. 암호화한 열의 조건은 값을 드러내므로 저장하지 않습니다. 연·월·일·시처럼 기간으로 고른 날짜(`dateGroupItem`)는 `periods`(`"2026-03"`)에 두고, `criteria`에도 지금 있는 날짜를 함께 적어 이 키를 모르는 이전 버전이 같은 행을 거르게 합니다.
- **필터의 비교 조건**: `1,500`, `2026/1/1`처럼 쓴 조건은 그 값과, 그렇게 쓴 글자를 모두 찾습니다. Excel의 "같음"은 화면에 보이는 글자로 찾으므로 표시 형식에 따라 더 적게 찾을 수 있습니다. `<>`는 Excel처럼 값으로 비교하고 글자로 저장된 숫자는 남깁니다.
- **xlsx의 글자** (`aegis-core/src/keep.rs`, `aegis-io/src/xml.rs`): XML의 줄 끝(CR LF, CR)은 읽을 때 LF 하나가 됩니다. 정말 있는 CR은 `_x000D_`, 속성 안의 줄바꿈은 `_x000a_`로 쓰고, 원래 `_x0041_`처럼 생긴 글자는 `_x005F_x0041_`로 써서 그대로 돌아오게 합니다. 셀뿐 아니라 수식·시트 이름·필터 값·피벗 제목·숫자 형식도 같습니다.
- **피벗의 정렬 순서**: `pivots[].orders`에 필드마다 `ascending`·`descending`, 직접 정한 항목 목록, 또는 정렬 기준인 값의 번호(내림차순은 `-1 - 번호`)를 둡니다. 암호화한 열의 항목 이름은 저장하지 않습니다.
- **시트 상태·보호·인쇄 설정** (`aegis-core/src/page.rs`): `Look.page`에 탭 숨김 상태, 인쇄 영역, 반복할 행·열, 페이지 나누기를 두고, `sheetProtection`·`pageSetup`·`headerFooter` 같은 xlsx 요소는 속성 그대로 보관합니다. `.aegis`에는 값이 있을 때만 `page` 키로 저장하므로 이 키를 모르는 이전 버전도 파일을 엽니다. 보호는 보존만 하고 강제하지 않습니다.
- **현지 시각**: `NOW()`·`TODAY()`와 스크립트의 현재 시각은 `date::local_now()`(운영체제의 시간대)를 씁니다. 감사 기록의 시각은 계속 UTC입니다.
- **CSV 숫자 열**: 소수 9자리 이하는 Decimal, 더 길거나 지수(`-7.2e-05`)가 있으면 유효숫자 17자리까지 배정밀도로 읽습니다. `12E3`처럼 소수점도 부호도 없는 지수 모양은 품목 코드일 수 있어 글자로 둡니다.
- **Excel 대조표**: `crates/aegis-core/tests/data/excel_answers.txt`는 Excel 2016이 계산한 수식 약 600개의 답이고 `answers_of_excel_itself`가 비교합니다.
- **xlsx의 환율표** (`aegis-io/src/xlsx_fx.rs`): Excel에는 환율표가 없으므로 사용자 지정 XML 파트 `customXml/item1.xml`(이름공간 `urn:aegissheet:exchange-rates:1`)에 씁니다. 표가 없는 파일에 `CONVERT_FX`의 저장된 결과가 있으면 그 결과로 환율을 되살리고 가져오기 경고에 적습니다.
- **xlsx 머리글 행**: 열 이름이 있는 시트는 첫 행에 머리글을 넣고 숨은 이름 `_AegisSchemaHeader`로 표시합니다. 다시 가져오면 머리글이 열 이름으로 돌아갑니다.
- **피벗 테이블**: 원본 범위·그룹 열·값 열·집계(합계·개수·평균)를 시트에 저장하는 라이브 피벗입니다. **데이터 → 피벗 테이블 모두 새로 고침**으로 다시 계산하고, xlsx에는 피벗 정의와 캐시를 써서 Excel에서도 새로 고칠 수 있습니다.
- **설정·복구 파일**: `%LOCALAPPDATA%\AegisSheet`에 `settings.txt`(테마·확대·검사기 패널과 너비·KPI 바), `recent.txt`, `recovery\`(5분마다 자동 저장, 정상 저장·종료 시 삭제)를 둡니다. 복구 사본도 `.aegis`라 암호화된 열은 암호문 그대로입니다.
