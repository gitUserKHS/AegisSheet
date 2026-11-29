# AegisSheet 아키텍처

이 문서는 코드를 고치기 전에 지켜야 할 구조를 정리합니다. 계층과 의존 방향, `.aegis` 파일 구조, 신뢰 경계(외부 입력·AI·암호화)와 각 경계의 한도를 설명합니다.

## 1. 계층과 의존 방향

의존은 한 방향으로만 흐릅니다. 아래 계층은 위 계층을 알지 못합니다.

```
aegis_core  ──►  aegis_security  ──►  aegis_mcp  ──►  실행 파일
(src/core)       (src/security)       (src/mcp,       (src/gui, src/cli,
                                       src/io)         tests)
```

| 계층 (CMake 타깃) | 파일 | 역할 | 허용되는 의존 |
|---|---|---|---|
| `aegis_core` | `types`, `storage`, `simd_kernels`, `formula`, `dag`, `versioning`, `sql_engine`, `workbook`, `currency`, `regex_lite`, `schema_contract`, `optimizer`, `tidy_engine`, `profiler`, `autofill.hpp` | 값 타입(Decimal128, 물리·ISO 4217 통화 단위, ISO 날짜), 환율 표, 희소 열 저장소, AVX2 통계·히스토그램·상관관계 커널, 수식 컴파일러·바이트코드 VM(벡터화 XLOOKUP 포함), 의존성 DAG(계보·재계산 시간), 셀 단위 버전 관리, SQL 엔진, 선형 시간 정규식, 열 데이터 계약, Bloat/수식 최적화기, Tidy Data 3-Layer 정규화, 과학적 프로파일러·스마트 아웃라인·KPI 요약, 워크북 모델 | C++20 표준 라이브러리만. `<windows.h>` 금지(`simd_kernels.cpp`의 `<intrin.h>`만 예외) |
| `aegis_security` | `crypto`, `gatekeeper`, `pii_scanner`, `safe_io`, `wasm_sandbox` | Windows CNG AES-256-GCM, PBKDF2, `SecurityGatekeeper`·`CapabilityToken`(Dry-Run 시뮬레이션·부분 승인·해시 체인 감사), 경량 PII 스캐너(주민등록번호·Luhn 카드·이메일·전화번호·API 키), CSV/ZIP/XML 무신뢰 검사, 연료 제한 WASM 인터프리터 | core + Windows SDK(`bcrypt`, `advapi32`) |
| `aegis_mcp` | `json`, `mcp_server`, `aegis_file`, `io/xlsx` | 자체 JSON, JSON-RPC 2.0 MCP 서버(stdio·Named Pipe), `.aegis` 저장/열기, `.xlsx`/`.xlsm` 읽기·쓰기(DEFLATE, VBA 바이너리 보존) | security + core |
| 실행 파일 | `gui_main`, `dialogs`, `cli_main`, `mcp_main`, `tests/*` | Direct2D/DirectWrite GUI, CLI, 독립 MCP 서버, 테스트 | 모든 라이브러리 |

규칙:

- 외부 C/C++ 라이브러리를 추가하지 않습니다. C++20 표준(`CMAKE_CXX_EXTENSIONS OFF`)과 Windows SDK만 씁니다.
- `/arch:AVX2`는 `simd_kernels.cpp` 한 파일에만 붙습니다. 실행 시 `__cpuid`와 `_xgetbv(0)`로 AVX2·OS 지원을 확인하고, 지원하지 않으면 스칼라 경로를 씁니다. x86/x64가 아닌 대상(ARM64)에서는 CMake가 플래그를 붙이지 않고, `avx2_*` 함수가 스칼라 함수로 바로 넘깁니다(`AEGIS_NO_X86_SIMD`로 x86에서도 강제할 수 있음).
- 금액·정밀 수치는 Decimal128 경로를 유지합니다. `00123`, `1-2` 같은 입력은 문자열로 보존하고 숫자·날짜로 임의 변환하지 않습니다.

### 실행 파일

| 파일 | 설명 |
|---|---|
| `aegis_gui.exe` | 데스크톱 앱. `AegisSheet.bat`로 실행 |
| `aegis_cli.exe` | 벤치마크, `--xlsx-info`, `--to-xlsx`, `--from-xlsx` 변환, `--validate-schema` 열 계약 검사, `export-audit` 감사 로그 내보내기(JSON/CSV), `optimize` 시트 최적화(Dry-Run/적용), `import-jsonl` JSONL 스트리밍 가져오기·SQL 뷰 |
| `aegis_mcp_server.exe` | `--stdio` 또는 실행 중인 GUI에 연결하는 `--connect-live <pid>` MCP 서버 |
| `aegis_tests.exe` | 56개 C++ 테스트 묶음 (암호화 백엔드가 없는 플랫폼에서는 암호화가 필요한 15개를 건너뜀) |
| `aegis_fuzz.exe` | 결정적 변이 퍼저(§4) |

## 2. 런타임 데이터 흐름

1. **입력**: GUI, CLI, MCP 요청, 파일(`.aegis`/`.xlsx`/`.csv`/`.wasm`).
2. **검증**: 파일은 `safe_io`·`xlsx`·`json`의 한도 검사를 먼저 통과해야 합니다. AI 요청은 `SecurityGatekeeper`가 토큰 권한을 확인한 뒤 스테이징 브랜치에 둡니다.
3. **적용**: `Workbook::set_cell` / `set_cells_batch`가 열 스키마(형식·단위)를 검사하고 값을 희소 열에 씁니다. 수식은 `FormulaCompiler`가 바이트코드로 컴파일합니다.
4. **재계산**: DAG가 영향받는 셀만 위상 순서로 다시 계산합니다(동적 배열 스필 포함). 모든 변경은 `VersionControl`에 커밋으로 남고, 실행 취소 스택에 들어갑니다.
5. **출력**: 화면, `.aegis`/`.xlsx`/`.csv` 저장, MCP 응답. 잠긴 암호화 열은 어느 출력에서도 평문으로 나가지 않습니다.

## 3. `.aegis` 파일 구조

UTF-8 JSON 문서입니다. 현재 `version`은 2입니다(무손실 숫자 저장 + 열별 암호화 ID). 알 수 없는 키는 무시하고 없는 키는 기본값을 쓰므로, 키를 추가해도 이전 파일을 계속 읽을 수 있습니다.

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
    "filter": { "header_row": 0, "c0": 0, "c1": 4, "criteria": [[col, "조건"]] },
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

- **값**: `values`의 두 번째 항목은 `CellValue::to_storage_string`으로 만든 무손실 문자열입니다(부동소수점 왕복 표기, Decimal128 원문, 단위 포함). 세 번째 항목 `"text"`는 숫자처럼 보이지만 문자열로 입력된 값(`00123`), `"error"`는 오류 리터럴을 뜻합니다.
- **암호화 열**: `encrypted_blobs`에 AES-256-GCM 결과만 저장합니다. AAD v2는 `"AEGIS-AAD-v2|" + enc_uid + "|" + key_id`이고, `enc_uid`는 열 이동·이름 변경에도 바뀌지 않는 열 ID입니다. `enc_uid`가 빈 열은 이전(v1) AAD로 쓰인 열이며, 키를 잠금 해제하면 v2로 다시 암호화됩니다.
- **변경 기록**: 암호화 열의 커밋은 이전·이후 값을 비운(redact) 채 저장합니다. 열을 암호화하면 그 열의 기존 기록도 지우며, 그 기록에는 해시도 남기지 않습니다(급여·주민등록번호처럼 경우의 수가 작은 값은 평문 해시로 되찾을 수 있기 때문). 암호화된 뒤의 편집에는 암호문의 SHA-256(`bhash`/`ahash`, `enc:` 접두사)만 남고, 읽을 때 `enc:`가 아닌 해시는 버립니다.
- **데이터 계약**: `not_null`·`unique`·`regex`·`min`·`max`는 값이 있을 때만 씁니다. 읽을 때 계약 정의가 손상되었으면(잘못된 정규식 등) 계약만 버리고 데이터는 엽니다.
- **환율 표**: `fx`가 없으면 빈 표입니다. 통화 코드는 ISO 4217 대문자, 환율은 양수 Decimal128 문자열입니다.

### 스키마 계약 파일

`aegis_cli --validate-schema`가 읽는 JSON입니다. 열은 머리글 이름(대소문자 무시)으로 맞추며, CSV에서 가져온 시트처럼 머리글이 열 이름에만 있으면 열 이름으로 맞춥니다.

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
- 수식 셀은 현재 계산 결과로 검사하고, 격리 시트에는 수식 문자열을 그대로 남깁니다. 암호화된 열은 복호화하지 않고 검사에서 빼며 격리 시트에는 `****`로 씁니다.

## 4. 신뢰 경계

### 4.1 외부 파일·데이터 (무신뢰 입력)

모든 파서는 직접 구현했으므로, 크기와 깊이를 명시적으로 제한하고 한도를 넘으면 오류를 돌려줍니다(예외나 크래시로 끝나지 않음).

| 입력 | 위치 | 한도·방어 |
|---|---|---|
| ZIP 컨테이너 | `safe_io::validate_zip_archive_safe`, `xlsx` | 중앙 디렉터리 기준 검사(각 로컬 헤더의 서명·이름·크기·범위 대조, 데이터 디스크립터 방식 허용, 겹치는 항목·ZIP64 거부), 경로 이탈(`../`, 절대 경로) 거부, 항목 10,000개, 전체 해제 크기 예산(가져오기 기본 1 GiB), 압축률 250:1(검사기 기본 100:1), CRC 검사, DEFLATE 출력은 선언 크기로 제한 |
| XML 부분 | `safe_io::validate_xml_safe`, `xlsx` SAX 파서 | `<!DOCTYPE`·`<!ENTITY`·`SYSTEM`/`PUBLIC` 거부(XXE·Billion Laughs), 엄격한 UTF-8 검사, 숫자 문자 참조는 완전한 형식의 실제 문자만 해석(서러게이트·U+0000·U+10FFFF 초과 무시) |
| JSON (MCP 요청, `.aegis`) | `mcp/json` | 엄격한 UTF-8, 중첩 64단계, 짝 없는 `\uD800`은 U+FFFD로 저장, MCP 요청 한 건 8 MiB |
| CSV | `safe_io::import_csv_safe` | 파일 512 MiB, 필드 64 KiB, 열 1,024개, UTF-8 BOM 제거, UTF-8이 아니면 시스템 코드 페이지에서 엄격 변환(실패 시 거부). 수식처럼 보이는 필드는 수식으로 컴파일하지 않고 텍스트 그대로 저장해 개수만 세며, CSV 내보내기에서 `'`로 무력화 |
| 수식 | `formula` | 괄호·함수 중첩 64단계, 연산자 연쇄 512개, 열은 XFD(16,384)까지 |
| 정규식 (열 계약) | `regex_lite` | 역추적 없는 Thompson NFA/Pike VM(입력 길이에 선형), 패턴 2,000바이트, 중첩 64단계, `{n,m}` 1,000 이하, 상태 20,000개 |
| 스키마 계약 파일 | `aegis_file::parse_schema_contract` | 4 MiB, 위 JSON 한도, 계약 정의 검증(정규식·경계값·형식) |
| 환율 표 텍스트 | `ExchangeRateTable::parse_text` | ISO 4217 코드만, 양수 환율, 같은 날짜의 정·역방향 중복 금지, 줄 번호가 붙은 오류 |
| SQL | `sql_engine` | WHERE 중첩 64단계, AND/OR 조건 1,000개, 숫자 리터럴은 예외 없이 검사 |
| JSONL / NDJSON | `io/jsonl` | 한 줄 4 MiB, 열 1,024개, 200만 행, 중첩 평탄화 8단계(그 아래는 JSON 텍스트), 원시 값 건너뛰기 64단계. 깨진 줄은 건너뛰고 그 줄에서 이미 쓴 셀은 되돌림 |
| Tidy 레시피 JSON | `TidyRecipe::from_json` | 모르는 키의 값 중첩 64단계, 정수 18자리, 머리글 1~10줄 |
| WASM | `wasm_sandbox` (`WasmPolicy`) | 연료 100,000, 메모리 16페이지(1 MiB), 호출 깊이 64, 값 스택 1,024(넘치면 트랩), 지역 변수 1,024, 가져오기(import) 금지, 섹션의 개수 필드는 남은 바이트 수를 넘을 수 없음, NaN·범위 밖 실수의 정수 변환(`trunc`)과 정수 인수는 트랩 |

### 4.2 AI(MCP) 경계

- **전송**: Named Pipe는 `FILE_FLAG_FIRST_PIPE_INSTANCE`와 `PIPE_REJECT_REMOTE_CLIENTS`로 만들고, 현재 사용자만 접근하는 DACL을 붙입니다. 실행 중 DACL은 SDDL로 확인할 수 있습니다.
- **권한**: 모든 도구 호출은 `CapabilityToken`(허용 시트, 읽기 전용, 트랜잭션당 셀 수, 삭제·WASM 허용, 스테이징 강제)을 `SecurityGatekeeper`가 검사합니다.
- **승인**: AI 변경은 `simulate_proposal`로 커밋 전 연쇄 재계산 영향(Before → After, Delta)을 미리 볼 수 있으며, 기본적으로 스테이징 브랜치에 쌓인 뒤 사람이 GUI 검토 다이얼로그에서 전체 또는 셀/범위 단위로 부분 승인·거절해야 본 시트에 반영됩니다. "AI 변경 자동 적용"은 그 세션에서 사용자가 직접 켜야 합니다.
- **감사**: 허용·차단된 모든 호출과 커밋 이력에 주체(`User`/`AI`/`System`), `actor_id`, `capability_token_id`, `timestamp_utc`, `rationale`이 SHA-256 해시 체인으로 기록되며, `aegis_cli export-audit`로 JSON/CSV로 내보낼 수 있습니다. 암호화 열은 평문 대신 `<ENCRYPTED>`와 해시 메타데이터만 남깁니다.
- **PII 보호**: CSV/XLSX 가져오기 및 대량 붙여넣기 완료 시 `PiiScanner`가 평문 민감정보 비율(기본 30% 이상)을 탐지해 비차단 배너로 원클릭 AES-256-GCM 열 암호화를 제안합니다. 이미 암호화된 열은 복호화하지 않고 건너뜁니다.
- **마스킹**: 에이전트에게 돌려주는 값(`for_agent = true`)에서 암호화 열은 키가 풀려 있어도 항상 `****`입니다.
- **수식 계보(`inspect_formula_lineage`)**: 토큰이 읽을 수 없는 시트의 노드와 그 노드를 지나는 간선·순환 경로는 빼고 `redacted_nodes`로 개수만 알려 줍니다. 값은 `read_range`와 같은 규칙으로 가립니다.

### 4.3 암호화 경계

- Windows CNG AES-256-GCM, PBKDF2-HMAC-SHA256 600,000회(새 키 기준). 키는 메모리에만 있고 "모든 키 잠그기"로 지웁니다.
- 키가 잠긴 열은 GUI·CSV/xlsx 내보내기·SQL·통계·MCP 어디서나 `****`로 가려지거나 제외됩니다(Fail-Closed).
- 이전 AAD를 쓰는 열이 잠겨 있으면, 그 시트의 구조 편집(정렬, 행·열 삽입/삭제)을 거부합니다. 키를 모르는 상태에서 암호문이 다른 행·열로 옮겨지는 일을 막기 위해서입니다.

### 4.4 사람(GUI) 경계

GUI는 같은 `Workbook` API를 사용하며 추가 권한이 없습니다. 열 형식·단위 검사는 엔진이 모든 입력(GUI·MCP·가져오기)에 적용합니다. 데이터 유효성 검사 규칙은 엔진의 `Workbook::check_validation`에 있고, 현재는 GUI의 셀 입력에 적용됩니다(Excel처럼 붙여넣기와 채우기는 검사하지 않음). 열 데이터 계약은 엔진(`Workbook::set_cell`)이 GUI·MCP 입력 모두에 적용하고, 붙여넣기·CSV 가져오기에서는 위반 행을 격리합니다.

## 5. 빌드·검증

| 목적 | 명령 |
|---|---|
| 로컬 빌드(+테스트) | `powershell -ExecutionPolicy Bypass -File scripts\build.ps1 -RunTests` |
| 헤드리스 빌드(GUI 제외) | `cmake -S . -B build-headless -G Ninja -DCMAKE_BUILD_TYPE=Release -DAEGIS_BUILD_GUI=OFF` → `cmake --build build-headless` → `ctest --test-dir build-headless` |
| AddressSanitizer 빌드 | `cmake -S . -B build-asan -G Ninja -DCMAKE_BUILD_TYPE=Release -DAEGIS_ENABLE_ASAN=ON -DAEGIS_DEPLOY_DIR=` → `cmake --build build-asan` → `ctest --test-dir build-asan` |
| 퍼징 | `aegis_fuzz.exe --iterations N --seed S [--target json\|jsonl\|inflate\|xlsx-zip\|xlsx-sheet\|xlsx-strings\|xlsx-styles\|csv\|sql\|formula\|cell-input\|regex\|fx-table\|schema\|pii\|tidy-recipe\|wasm\|aegis-file] [--max-ms M]` |

- `aegis_fuzz`는 외부 엔진 없이 고정 시드 PRNG로 시드 코퍼스를 변이시킵니다. 같은 시드와 반복 횟수로 실패를 그대로 재현할 수 있고, 실패한 입력은 `fuzz-failure-<대상>-<번호>.bin`으로 저장됩니다. 입력 하나가 크래시, 새어 나온 C++ 예외, 제한 시간(기본 3초) 초과 중 하나라도 일으키면 실패입니다. ctest는 대상마다 `AEGIS_FUZZ_ITERATIONS`(기본 400)번 실행합니다.
- 실행 파일은 `/STACK:8388608`(8 MiB)로 링크합니다. 재귀 파서의 깊이 한도는 1 MiB 작업 스레드 스택에서도 안전하도록 정했고, 8 MiB는 그 위의 여유분입니다.
- **CI** (`.github/workflows/ci.yml`): 모든 push·PR에서 `windows-latest`로 정적(`/MT`) Release 빌드와 AddressSanitizer 빌드를 돌리고 ctest(단위 테스트 + 퍼징)를 실행합니다.
- **Release** (`.github/workflows/release.yml`): `v*.*.*` 태그를 push하면 테스트를 통과한 빌드에서 `aegis_gui.exe`, `aegis_cli.exe`, `aegis_mcp_server.exe`, `AegisSheet.bat`, `README.md`, `LICENSE`를 ZIP으로 묶어 SHA-256과 함께 GitHub Release에 올립니다. 수동 실행(workflow_dispatch)은 아티팩트만 만듭니다.

## 6. 기능별 메모 (Phase 2–5)

### 6.1 AI 제안 Dry-Run·감사 로그 (Phase 2)

- `VersionControl::simulate_proposal`은 오버레이 위에서 직접 편집과 모든 후행 수식을 다시 계산해 Before → After와 변화량(Decimal128 경로 우선)을 돌려주고, 통합 문서는 바꾸지 않습니다. `approve_partial`·`reject_partial`은 선택한 셀만 반영·거절하며 선택한 부분 집합이 순환 참조를 만들면 거부합니다.
- `export_audit_trail_json/csv`는 커밋 이력을 내보냅니다. CSV에서 `=`, `+`, `@`, 탭, CR, 또는 숫자가 아닌 `-…`로 시작하는 필드는 앞에 `'`를 붙입니다(수식 주입 방지). 음수는 그대로 둡니다.

### 6.2 시트 최적화 (Phase 3.1)

- `SheetOptimizer::run`은 항상 사본(환율·암호화·WASM 훅 공유)에 먼저 적용하고 모든 수식 결과를 원본과 비교합니다. 하나라도 다르면 `ok = false`로 원본에 적용하지 않습니다. `TODAY()` 같은 휘발성 수식과 그 후행 셀은 비교에서 빼고 `volatile_cells_skipped`로 셉니다.
- 유령 서식은 데이터가 있는 마지막 행·열 밖의 서식입니다. 데이터 영역 안 빈 셀의 서식(표 테두리, 입력 칸 채우기)은 남깁니다. 기본값과 같은 서식 항목은 위치와 관계없이 지웁니다.

### 6.3 Tidy Data (Phase 3.2)

- 채우기(fill-down)는 왼쪽부터 처음으로 숫자가 절반 이상인 열이 나오기 전까지의 라벨 열에만 적용합니다. 수치 열의 빈 칸은 빈 칸으로 남습니다.
- 합계 대조는 열마다 합니다. 총계 행이 있으면 그 행, 없으면 소계 행들의 합을 기준으로, 기준 행에 숫자가 있는 열만 데이터 행 합계(Decimal128, 병합 블록은 한 번)와 비교하고 다른 열을 `mismatched_columns`와 `_Digest_`에 남깁니다.

### 6.4 JSONL 스트리밍 & 동적 SQL 바인딩 (Phase 4.1)

- `src/io/jsonl.hpp/.cpp`는 256 KiB 버퍼로 한 줄씩 읽어 4,096행 희소 열 청크에 바로 적재합니다. 중첩 객체는 점 표기법(`user.id`)으로 펼치거나(`flatten_nested`) 원본 JSON 텍스트로 보관합니다. 문자열(`"00123"`, `"1-2"`)은 변환하지 않습니다.
- 숫자 형식: 정수는 Int64, 지수 없이 소수 9자리 이하인 숫자(`19.99`)는 Decimal128, 그 밖은 Double입니다. 열 형식은 값을 바꾸지 않는 쪽으로만 넓힙니다(Int64 → Decimal128, 모든 정수가 2^53 이하일 때만 Int64 → Double, 그 밖의 조합은 Any).
- `SqlEngine`은 JOIN 없는 집계를 O(그룹 수) 메모리로 스트리밍합니다. 정수·Decimal128 값의 SUM은 Decimal128로 더하고(Int64 열의 SUM 결과 형식은 Decimal128), MIN/MAX는 원래 값을 그대로 돌려줍니다. Double이 섞이면 그 그룹은 부동소수점입니다. AVG는 Double입니다. `bind_query_sheet` / `refresh_bound_view` / `refresh_all_bound_views`의 SQL 바인딩은 `.aegis`에 저장됩니다.

### 6.5 WASM UDF & SHA-256 검증 (Phase 4.2)

- `=WASM("mod", "func", ...)`, `=WASM.MY_FUNC(A1, B1)`, `=WASM.MOD.FUNC(A1, B1)`을 지원합니다. `Decimal128Scaled` ABI는 모든 매개변수·반환값이 `i64`인 함수에 Decimal128을 10^9배 정수로 넘깁니다.
- 호출마다 `WasmPolicy`(연료 100,000, 메모리 1 MiB / 16페이지, 호출 깊이 64, 가져오기 금지)가 적용되고, 한도를 넘으면 `#WASM_LIMIT!`(`ErrorCode::WasmLimit`), 그 밖의 트랩은 `#WASM!`입니다.
- `.aegis`에는 모듈 바이너리(hex)와 SHA-256, UDF 바인딩이 저장됩니다. 읽을 때 모든 모듈을 임시 샌드박스에서 검증한 뒤에만 호출자의 샌드박스와 바꿉니다. 해시가 하나라도 맞지 않으면 파일을 열지 않고 기존 샌드박스(내장 UDF 포함)도 그대로 둡니다. WASM 항목이 없는 파일은 기존 샌드박스를 건드리지 않습니다. `aegis_mcp_server --file`과 `aegis_cli optimize`도 모듈을 읽고 다시 저장합니다.

### 6.6 로컬 시나리오 브랜치 & 3-Way 머지 (Phase 5.1)

- `VersionControl`은 동일 통합 문서 안에서 경량 시나리오 브랜치(`main`, `scenario_optimistic` 등)의 생성(`create_scenario_branch`), 전환(`checkout_scenario_branch`), 삭제(`delete_scenario_branch`), 3-Way 비교(`diff_scenario_branches`) 및 병합(`merge_scenario_branch`)을 제공합니다.
- 두/세 `.aegis` 파일 간 비교·병합도 동일한 구조적 엔진(`diff_workbooks_2way`, `diff_workbooks_3way`, `merge_workbooks_3way`)으로 값·수식·서식(`CellStyle`) 차이를 계산합니다. 서로 다른 셀 변경이나 한쪽은 값·다른 쪽은 서식만 바꾼 변경은 무충돌 자동 병합되며, 같은 셀을 다르게 수정한 충돌은 해결안(`Ours` / `Theirs` / `Manual`)이 주어지기 전까지 원본을 변경하지 않고(Fail-Closed) 충돌 목록을 반환합니다.
- 암호화 열의 스냅샷은 평문 없이 AEAD 암호문 블롭만 보존하며, `Manual` 평문 덮어쓰기는 보안 정책으로 차단됩니다.
- 브랜치 전환·병합은 셀 내용·수식·셀 서식·열 스키마와 병합 셀 범위를 바꾸고(`create_or_replace_sheet`), 조건부 서식·필터·차트·틀 고정·행 높이·유효성 검사는 시트에 그대로 둡니다. 병합 셀 정보가 없는 이전 파일의 스냅샷은 시트의 병합 셀을 건드리지 않습니다.
- 암호문은 쓰인 열에만 묶입니다(AAD v2 = `enc_uid` + `key_id`). 병합은 열의 암호화 여부·`key_id`·`enc_uid`가 양쪽에서 같을 때만 내용을 옮기고, 다르면 아무것도 쓰지 않고 실패합니다. 암호화 열에는 평문을, 평문 열에는 암호문을 넣지 않습니다.
- `encrypt_existing_column`은 다른 브랜치 스냅샷(기준·최신)의 같은 열도 같은 키로 암호화합니다(`encrypt_scenario_column`). 그 브랜치로 돌아가도 값이 남고, 스냅샷과 `.aegis`에는 평문이 남지 않습니다. 수식 텍스트처럼 암호화할 수 없는 값은 버립니다. 시나리오 브랜치 상태는 `.aegis`에 영속화되며 CLI(`branch` / `diff` / `merge`)와 GUI 충돌 해결 다이얼로그에서 사용할 수 있습니다.

### 6.7 OS 종속 계층 추상화 & 헤드리스 빌드 (Phase 5.2)

- `aegis_core`(`src/core/`)는 `<windows.h>` 의존성이 0건인 순수 C++20 계층입니다.
- POSIX용 `crypto_posix.cpp`는 아직 AES-256-GCM·PBKDF2 백엔드가 없어 키 생성·암호화·복호화가 모두 실패합니다(fail-closed: 평문으로 대신 저장하지 않음). `platform_crypto_available()`이 `false`를 돌려주며, 테스트는 암호화가 필요한 묶음을 `[SKIP]`으로 보고하고 56번 묶음이 fail-closed 동작을 확인합니다. Named Pipe IPC(`ipc_posix.cpp`)도 비활성이며 `--stdio`만 지원합니다.
- CI(`.github/workflows/ci.yml`)의 `linux-headless` 작업이 Ubuntu GCC로 `AEGIS_BUILD_GUI=OFF` 구성을 빌드하고 테스트·퍼징 코퍼스를 실행합니다.
- 암호화(`platform_crypto.hpp` → `crypto_win32.cpp` / `crypto_posix.cpp`), UTF-8 경로·원자적 쓰기 잠금(`platform_io.hpp` → `platform_io_win32.cpp` / `platform_io_posix.cpp`), MCP 로컬 IPC(`mcp_server.hpp` → `ipc_win32.cpp` / `ipc_posix.cpp`)를 OS별 소스 파일로 분리해 `crypto.cpp`, `safe_io.cpp`, `jsonl.cpp`, `aegis_file.cpp`, `mcp_server.cpp`에서 플랫폼 헤더를 제거했습니다.
- `CMakeLists.txt`의 `AEGIS_BUILD_GUI=OFF` 옵션으로 Direct2D/Win32 GUI 의존성 없이 헤드리스 바이너리(`aegis_cli`, `aegis_mcp_server`, `aegis_tests`, `aegis_fuzz`)만 독립 빌드할 수 있습니다.

### 6.8 코드 리뷰 3차 반영 (성능·정확성)

- **정확한 집계**: `aggregate_range`는 Decimal 열의 MIN/MAX를 Decimal로 돌려주고, 날짜·다른 단위가 섞이거나 열마다 단위·숫자 형식이 다르면 `needs_general`로 일반 함수 경로를 쓰게 합니다. 합계 오버플로는 `#NUM!`입니다. 수식 결과·스필 값은 범위가 짧으면 행 단위로 찾아보고, 길면 캐시를 그대로 훑습니다(매 호출 전체 복사 제거).
- **여러 행 삭제**: `delete_rows`는 열마다 한 번(`Column::delete_rows`), 수식 재작성도 한 번(`formula_after_rows_delete`) 수행하고 서식·행 높이를 한 번에 옮깁니다. 결과는 한 행씩 지운 것과 같습니다(54번 묶음). 수식 조건부 서식의 첫 행이 지워지면 다음 남는 행 기준으로 조건식을 옮깁니다(`#REF!` 방지). 한도는 열당 2,000,000셀입니다.
- **일괄 입력**: `set_cells_batch`는 각 셀의 재계산을 모아 마지막에 한 번 재계산합니다(`deferred_recalc_`).
- **GUI 그리기**: 수식 조건부 서식은 (규칙, 오프셋)마다 한 번만 컴파일하고, 상태 표시줄 선택 합계(정수·Decimal은 정확한 합)는 리비전·선택·필터가 바뀔 때만, 감사 로그 체인 검증은 항목이 늘었을 때만 다시 계산합니다. 마우스 처리기는 대화상자·메뉴를 열기 전에 게이트키퍼 잠금을 풀어 그동안 MCP 요청이 멈추지 않습니다. 시트 최적화는 묻는 동안 잠금을 풀고, 그 사이 문서가 바뀌지 않았으면 검증된 사본을 다시 만들지 않습니다(`candidate_already_verified`).
- **정렬**: Double 값으로 먼저 비교하고 같은 Double로 반올림되는 값끼리는 정확한 Decimal로 비교해 엄격한 약순서를 지킵니다. 행 높이도 행과 함께 옮깁니다.
- **동적 배열**: 막힌 배열은 자기 자리를 막던 셀이 비면(다른 배열이 줄어든 경우 포함) 다시 계산됩니다.
- **xlsx**: 열 이름 머리글 행은 숨은 정의 이름 `_AegisSchemaHeader`로 표시하고, 가져올 때 열 이름으로 돌린 뒤 행 삭제와 같은 방식으로 지웁니다(되돌리기 기록에는 남기지 않음). 시간이 있는 날짜는 일련번호(Double)와 표시 형식으로 가져옵니다(날짜 형식에는 시간 칸이 없음). 내장 시간 형식(18–21, 45–47)도 유지합니다.
- **대소문자 무시 비교**: `lower32`는 라틴-1, 라틴 확장-A, 그리스, 키릴, 전각 라틴 문자를 1:1로 소문자화합니다(한글·한자는 대소문자 없음). 비교·XLOOKUP 해시 경로·와일드카드가 같은 규칙을 씁니다.
