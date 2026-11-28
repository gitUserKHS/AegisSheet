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
- `/arch:AVX2`는 `simd_kernels.cpp` 한 파일에만 붙습니다. 실행 시 `__cpuid`와 `_xgetbv(0)`로 AVX2·OS 지원을 확인하고, 지원하지 않으면 스칼라 경로를 씁니다.
- 금액·정밀 수치는 Decimal128 경로를 유지합니다. `00123`, `1-2` 같은 입력은 문자열로 보존하고 숫자·날짜로 임의 변환하지 않습니다.

### 실행 파일

| 파일 | 설명 |
|---|---|
| `aegis_gui.exe` | 데스크톱 앱. `AegisSheet.bat`로 실행 |
| `aegis_cli.exe` | 벤치마크, `--xlsx-info`, `--to-xlsx`, `--from-xlsx` 변환, `--validate-schema` 열 계약 검사, `export-audit` 감사 로그 내보내기(JSON/CSV), `optimize` 시트 최적화(Dry-Run/적용) |
| `aegis_mcp_server.exe` | `--stdio` 또는 실행 중인 GUI에 연결하는 `--connect-live <pid>` MCP 서버 |
| `aegis_tests.exe` | 43개 C++ 테스트 묶음 |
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
- **변경 기록**: 암호화 열의 커밋은 이전·이후 값을 비운(redact) 채 저장합니다. 열을 암호화하면 그 열의 기존 기록도 지웁니다.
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
| ZIP 컨테이너 | `safe_io::validate_zip_archive_safe`, `xlsx` | 경로 이탈(`../`, 절대 경로) 거부, 항목 10,000개, 전체 해제 크기 예산(가져오기 기본 1 GiB), 압축률 250:1(검사기 기본 100:1), CRC 검사, DEFLATE 출력은 선언 크기로 제한 |
| XML 부분 | `safe_io::validate_xml_safe`, `xlsx` SAX 파서 | `<!DOCTYPE`·`<!ENTITY`·`SYSTEM`/`PUBLIC` 거부(XXE·Billion Laughs), 엄격한 UTF-8 검사, 숫자 문자 참조는 완전한 형식의 실제 문자만 해석(서러게이트·U+0000·U+10FFFF 초과 무시) |
| JSON (MCP 요청, `.aegis`) | `mcp/json` | 엄격한 UTF-8, 중첩 64단계, 짝 없는 `\uD800`은 U+FFFD로 저장, MCP 요청 한 건 8 MiB |
| CSV | `safe_io::import_csv_safe` | 파일 512 MiB, 필드 64 KiB, 열 1,024개, 수식 주입(CSV injection) 형태의 필드 무력화 |
| 수식 | `formula` | 괄호·함수 중첩 64단계, 연산자 연쇄 512개, 열은 XFD(16,384)까지 |
| 정규식 (열 계약) | `regex_lite` | 역추적 없는 Thompson NFA/Pike VM(입력 길이에 선형), 패턴 2,000바이트, 중첩 64단계, `{n,m}` 1,000 이하, 상태 20,000개 |
| 스키마 계약 파일 | `aegis_file::parse_schema_contract` | 4 MiB, 위 JSON 한도, 계약 정의 검증(정규식·경계값·형식) |
| 환율 표 텍스트 | `ExchangeRateTable::parse_text` | ISO 4217 코드만, 양수 환율, 같은 날짜의 정·역방향 중복 금지, 줄 번호가 붙은 오류 |
| SQL | `sql_engine` | WHERE 중첩 64단계, AND/OR 조건 1,000개, 숫자 리터럴은 예외 없이 검사 |
| WASM | `wasm_sandbox` (`WasmPolicy`) | 연료 100,000, 메모리 16페이지(1 MiB), 호출 깊이 64, 값 스택 1,024(넘치면 트랩), 지역 변수 1,024, 가져오기(import) 금지, 섹션의 개수 필드는 남은 바이트 수를 넘을 수 없음 |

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
| AddressSanitizer 빌드 | `cmake -S . -B build-asan -G Ninja -DCMAKE_BUILD_TYPE=Release -DAEGIS_ENABLE_ASAN=ON -DAEGIS_DEPLOY_DIR=` → `cmake --build build-asan` → `ctest --test-dir build-asan` |
| 퍼징 | `aegis_fuzz.exe --iterations N --seed S [--target json\|jsonl\|inflate\|xlsx-zip\|xlsx-sheet\|xlsx-strings\|xlsx-styles\|csv\|sql\|formula\|cell-input\|regex\|fx-table\|schema\|pii\|tidy-recipe\|wasm\|aegis-file] [--max-ms M]` |

### 5.1 대용량 JSONL 스트리밍 & 동적 SQL 바인딩 (Phase 4.1)

- `src/io/jsonl.hpp/.cpp` (`aegis_mcp`): 256 KiB 스트리밍 버퍼와 단일 패스 재사용 스크래치 버퍼 파서로 수백 MB `.jsonl`/`.ndjson` 파일을 전체 메모리 적재 없이 4096행 희소 열 청크(`Column`)로 직접 적재합니다.
- 중첩 JSON 객체는 기본값으로 점 표기법(`user.id`)으로 평탄화하거나, 옵션(`flatten_nested = false`)으로 원본 JSON 문자열 열로 유지할 수 있으며 `"00123"`, `"1-2"` 같은 문자열은 절대 숫자/날짜로 강제 변환하지 않습니다.
- `SqlEngine`은 단일 테이블 `GROUP BY`/집계 쿼리에 대해 O(그룹 수) 메모리의 스트리밍 집계 패스를 사용해 50만 행 이상에서도 메모리 급증 없이 고속 집계하며, `bind_query_sheet` / `refresh_bound_view` / `refresh_all_bound_views`로 동적 SQL 뷰 바인딩을 `.aegis` 파일에 영속화합니다.

### 5.2 WASM UDF 워크플로 & SHA-256 무결성 검증 (Phase 4.2)

- `WasmSandbox`는 `=WASM("mod", "func", ...)`뿐 아니라 단축 호출 `=WASM.MY_FUNC(A1, B1)` 및 `=WASM.MOD.FUNC(A1, B1)`을 지원하며, `Float64`와 부동소수점 오차가 없는 고정소수점($10^9$ 스케일 `i64`) `Decimal128Scaled` ABI를 모두 제공합니다.
- 모든 호출은 `WasmPolicy`(연료 100,000, 메모리 1 MiB / 16페이지, 호출 깊이 64, 호스트 임포트 금지)를 강제하며, 정책 한도를 초과하면 `#WASM_LIMIT!` (`ErrorCode::WasmLimit`)를 반환합니다.
- `.aegis` 저장 시 등록된 `.wasm` 바이너리와 UDF 바인딩이 SHA-256 해시와 함께 저장되며, 로드 시 SHA-256 무결성 불일치가 감지되면 Fail-Closed로 로드를 거부합니다.

- `aegis_fuzz`는 외부 엔진 없이 고정 시드 PRNG로 시드 코퍼스를 변이시킵니다. 같은 시드와 반복 횟수로 실패를 그대로 재현할 수 있고, 실패한 입력은 `fuzz-failure-<대상>-<번호>.bin`으로 저장됩니다. 입력 하나가 크래시, 새어 나온 C++ 예외, 제한 시간(기본 3초) 초과 중 하나라도 일으키면 실패입니다. ctest는 대상마다 `AEGIS_FUZZ_ITERATIONS`(기본 400)번 실행합니다.
- 실행 파일은 `/STACK:8388608`(8 MiB)로 링크합니다. 재귀 파서의 깊이 한도는 1 MiB 작업 스레드 스택에서도 안전하도록 정했고, 8 MiB는 그 위의 여유분입니다.
- **CI** (`.github/workflows/ci.yml`): 모든 push·PR에서 `windows-latest`로 정적(`/MT`) Release 빌드와 AddressSanitizer 빌드를 돌리고 ctest(단위 테스트 + 퍼징)를 실행합니다.
- **Release** (`.github/workflows/release.yml`): `v*.*.*` 태그를 push하면 테스트를 통과한 빌드에서 `aegis_gui.exe`, `aegis_cli.exe`, `aegis_mcp_server.exe`, `AegisSheet.bat`, `README.md`, `LICENSE`를 ZIP으로 묶어 SHA-256과 함께 GitHub Release에 올립니다. 수동 실행(workflow_dispatch)은 아티팩트만 만듭니다.
