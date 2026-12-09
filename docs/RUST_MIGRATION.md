# C++ → Rust 전환 계획 (AegisSheet 2)

AegisSheet 1.x(C++20, 약 5만 줄)를 단계별로 Rust로 다시 작성하면서 과학·수학·경제학용 STEM 계산 엔진을 더합니다.
각 단계가 끝날 때마다 테스트로 확인하고, 다음 단계는 확인 후 시작합니다. C++ 코드는 마지막 단계에서 지웁니다.

## 의존성 원칙

- `aegis-core`, `aegis-stem`, `aegis-cli`: Rust 표준 라이브러리만 사용합니다(외부 크레이트 없음).
- `aegis-security`, `aegis-io`도 외부 크레이트 없이 작성했습니다. 암호화·키 유도·난수는 직접 구현하지 않고 운영체제 라이브러리를 부릅니다.
  Windows는 CNG(`bcrypt.dll`)를 직접 링크하고, Linux·macOS는 실행할 때 OpenSSL `libcrypto`를 `dlopen`으로 불러옵니다(빌드에 개발 패키지가 필요 없음).
- 운영체제 계층(R4의 Direct2D GUI): Microsoft의 `windows`/`windows-sys` 크레이트만 허용합니다.
- 최소 Rust 버전 1.80, 라이선스 MIT.

## 작업 공간 구조

| 크레이트 | 내용 |
|---|---|
| `crates/aegis-stem` | 수치 해석 엔진. 식 파서·컴파일러·기호 미분, ODE(Euler·Heun·RK4·Dormand–Prince RK45·암시적 사다리꼴), PDE(Crank–Nicolson 반응-확산, 파동), 선형대수(LU·QR·Cholesky·SVD·고유값·행렬 지수), Monte Carlo(xoshiro256**, 결정적 병렬), 금융공학, 최적화(Nelder–Mead·BFGS·차분 진화·GA·벌점 제약), 선형계획(2단계 심플렉스), 수치 미적분, 회귀·곡선 맞춤, 민감도(토네이도·Sobol), 트러스 FEM |
| `crates/aegis-core` | Decimal128(소수 9자리 정확 계산), SI·ISO 4217 단위, ISO 날짜, 엄격한 입력 해석, 엑셀 호환 수식 파서·평가기(동적 배열), 함수 약 230개, STEM 함수 62개, 통합 문서(의존성 순서 재계산·순환 검출·spill) |
| `crates/aegis-security` | AES-256-GCM 열 암호화와 키 저장소(PBKDF2-HMAC-SHA256, 키 확인값, 셀별 AAD), PII 탐지(주민·법인등록번호, 카드, 계좌, 전화, 이메일, API 키 등), 수식 주입·ZIP 폭탄·경로 조작·XML 엔티티 방어, 원자적 파일 쓰기, CP949→UTF-8, SHA-256 |
| `crates/aegis-io` | `.aegis` v2(JSON)·v3(ZIP) 읽기/쓰기, xlsx 가져오기/내보내기, CSV, JSONL, 감사 기록 내보내기, DEFLATE 압축·해제, ZIP, XML, JSON |
| `crates/aegis-cli` | `aegis` 명령: `eval`, `book`, `template stem`, `functions`, `open`, `convert`, `encrypt`, `decrypt`, `pii`, `audit` |

## 단계

| 단계 | 범위 | 상태 |
|---|---|---|
| **R1** | Rust 작업 공간, 코어(Decimal128·단위·날짜·값·수식·함수·통합 문서), STEM 엔진, STEM 시트 함수, 4시트 템플릿, CLI, CI | 완료 |
| **R2** | 파일 입출력과 보안: `.aegis` v3 읽기/쓰기, xlsx 가져오기/내보내기(DEFLATE 포함), CSV·JSONL, AES-256-GCM 열 암호화(CNG / Linux용 구현), 감사 로그, PII 탐지, 안전한 파일 쓰기 | 완료 |
| R3 | MCP 서버(JSON-RPC 2.0, stdio·named pipe·Unix 소켓), 제안 검토·부분 승인, SQL 엔진, tidy, 과학 브리핑, WASM UDF 샌드박스 | 예정 |
| R4 | Direct2D/DirectWrite GUI(`windows` 크레이트), 자동 업데이트, 설치 프로그램 연결 | 예정 |
| R5 | 결과 비교 후 C++ 소스·CMake 제거, 릴리스 2.0.0 | 예정 |

## R1에서 C++과 달라진 점

- 셀에 직접 입력한 `0.1` 같은 소수(소수점 아래 9자리 이하)는 수식 리터럴과 똑같이 Decimal128로 저장됩니다. 그래서 `=A1+A2=0.3`이 `TRUE`입니다. 지수 표기(`1e5`)는 C++과 같이 텍스트로 남습니다.
- 재계산은 매번 전체 수식을 의존성 순서로 한 번씩 평가합니다(증분 재계산은 R4에서 GUI와 함께 도입).
- `TODAY()`/`NOW()`는 UTC 기준입니다(호스트가 현지 시각을 줄 수 있음).

## R2 호환성 확인

C++ 1.3.4가 만든 파일과 서로 읽고 쓰는지 직접 확인했습니다.

- C++이 쓴 `.aegis`를 Rust로 읽고 v2·v3로 다시 쓰면, C++ `aegis_cli diff`에서 바뀐 셀이 0개입니다.
- Rust가 쓴 xlsx를 C++이 가져오면 수식 44개가 모두 살아 있고, Python openpyxl에서도 열립니다(한글 시트 이름, `_xlfn.` 함수, 계산값 포함).
- C++이 암호화한 열을 Rust가 올바른 암호로 풀고, 틀린 암호는 거부합니다. 반대로 Rust가 새 키로 암호화한 열도 C++이 풉니다.
- System·User·AI 커밋 6개와 암호화 열 변경이 담긴 C++ 파일에서, Rust의 감사 기록 JSON·CSV가 C++ 출력과 같고(CSV는 바이트까지 같음) 해시 체인 검증 결과도 같습니다.

## R2에서 C++과 달라진 점과 남은 일

- Rust 엔진은 아직 편집 기록(커밋)을 새로 만들지 않습니다. C++이 쓴 기록은 그대로 보존·검증·내보냅니다(버전 관리 이식은 R3).
- CSV 가져오기의 열 계약(`schema_contract`)과 격리 시트(`_Quarantine_`)는 아직 없습니다.
- xlsx: 서식·차트·피벗·조건부 서식·병합은 아직 옮기지 않았습니다. 값·수식(공유·배열·동적 배열)·날짜·단위 서식·틀 고정·열 너비·이름 정의만 다룹니다. 내보낼 때 열 이름 머리글 행은 넣지 않습니다.
- `LET`/`LAMBDA` 매개변수(`_xlpm.`)는 접두어만 떼어 읽습니다.
- 잠긴 암호화 열을 CSV로 내보내면 `****`로 씁니다. 평문이 필요하면 `--include-decrypted`와 암호를 줍니다.

## 아직 Rust로 옮기지 않은 C++ 기능

다음은 해당 단계에서 옮길 때까지 C++ 버전(1.3.x)에서만 동작합니다.

- 코어: 버전 관리·브랜치·3-way 병합(`versioning`), SQL 엔진, Tidy Data, AVX2 프로파일러, 시트 최적화, 열 스키마 계약(`schema_contract`), 정규식, 환율표와 `CONVERT_FX`, 구조적 참조·`LAMBDA`, `OFFSET`/`INDIRECT`, 채우기 시 참조 조정과 행·열 삽입/삭제, 서식(style map)
- 보안: 게이트키퍼(권한 토큰·제안 승인), WASM 샌드박스 (R3)
- MCP 서버 (R3), GUI·업데이터 (R4)

## 빌드와 테스트

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run --release -p aegis-cli -- template stem
cargo run --release -p aegis-cli -- convert data.xlsx data.aegis
$env:AEGIS_PASSPHRASE = '...'; cargo run --release -p aegis-cli -- encrypt data.aegis --sheet Sheet1 --col B --key hr
```

암호는 명령줄 인자로 받지 않습니다. 환경 변수 `AEGIS_PASSPHRASE`(또는 `--pass-env 이름`)로 넘깁니다.

GitHub Actions의 `rust` 작업이 Windows와 Ubuntu에서 서식 검사·clippy·테스트·CLI 확인, 파일 변환·암호화 확인을 실행합니다.
