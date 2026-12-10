# AegisSheet 2 STEM 함수 안내 (Rust 엔진)

AegisSheet 2의 Rust 엔진에는 엑셀 호환 함수 약 230개와 과학·수학·경제학용 STEM 함수 62개가 들어 있습니다.
STEM 함수는 셀에서 바로 쓰며, 결과 대부분은 머리글이 붙은 표로 아래·오른쪽 셀에 펼쳐집니다(동적 배열 spill).
전체 목록은 `aegis functions STEM`, 함수 하나의 인수와 검증된 예제·결과는 `aegis function ODE.SOLVE`처럼 볼 수 있습니다. AI 에이전트용 영어 안내는 [AI_GUIDE.md](AI_GUIDE.md)이고, MCP 도구 `describe_function`·`try_formula`로도 같은 내용을 봅니다.

## 공통 규칙

| 인자 | 쓰는 법 |
|---|---|
| 방정식 | 텍스트 `"dx/dt = a*x - b*x*y; dy/dt = d*x*y - g*y"`. `x' = ...`도 됩니다. `energy = 0.5*v^2`처럼 미분이 아닌 식은 보조 변수가 되어 출력 열에 추가됩니다. 여러 셀에 한 줄씩 나눠 적은 범위도 받습니다. |
| 수식(식) | 텍스트 `"sin(x)*exp(-x^2)"`. 연산자 `+ - * / ^`, 비교 `< <= > >= == !=`, `&& ||`. 함수 `sin cos tan asin acos atan atan2 sinh cosh tanh exp ln log log10 log2 sqrt cbrt abs sign floor ceil round trunc mod min max sum pow hypot clamp if step pulse sigmoid relu gamma lgamma erf erfc normcdf normpdf norminv deg rad` 등. 상수 `pi`, `e`, `inf`. |
| 매개변수 | 텍스트 `"k=4, w=sqrt(k/m)"`(앞에서 정의한 이름 사용 가능), 두 열 범위(이름 \| 값), 두 행 범위(이름 위, 값 아래) |
| 초기값 | 매개변수와 같은 형식, 또는 상태 변수 순서대로 적은 숫자 범위 |
| 확률분포 | `"Z~N(0,1); u~U(0,1)"` 또는 두 열 범위(이름 \| 분포). `N(평균,표준편차)`, `U(a,b)`, `LN(mu,s)`, `exp(rate)`, `tri(a,c,b)`, `beta(a,b)`, `gamma(k,theta)`, `t(nu)`, `pois(l)`, `bern(p)`, `int(a,b)`, 숫자(상수) |
| 구간 | `"x=0..1, y=-pi..pi"` 또는 세 열 범위(이름 \| 하한 \| 상한) |
| 난수 시드 | 같은 시드면 스레드 수와 관계없이 항상 같은 결과가 나옵니다(결정적 병렬 Monte Carlo). |

계산에 실패하면 셀에 `#NUM!`·`#VALUE!`가 표시되고, CLI는 이유를 함께 출력합니다(예: `reason: matrix is singular`).

## 함수 묶음

### 선형대수
`MMULT` `MINVERSE` `MDETERM` `MUNIT` `MPOWER`(음수면 역행렬의 거듭제곱) `MEXP`(행렬 지수) `MTRACE` `MRANK` `MCOND` `PINV` `LINSOLVE`(정방이 아니면 최소제곱) `CHOLESKY` `QR.Q` `QR.R` `SVD` `EIGEN`(실수부 \| 허수부) `EIGVEC`(대칭 행렬) `CORRMAT` `COVMAT`

응용 모형: `MARKOV.STEADY`(정상 분포), `MARKOV.DIST`(n단계 후 분포), `MARKOV.ABSORB`(흡수까지 기대 단계·흡수 확률), `LEONTIEF`(산업연관 총산출).

### 시간에 따른 변화 (미분방정식)
- `ODE.SOLVE(방정식, 초기값, 끝시각, [dt], [방법], [매개변수], [시작시각])` — 시각·상태·보조 변수 표. 방법: `EULER`, `HEUN`, `RK4`(기본), `RK45`(적응형 Dormand–Prince, 출력은 dt 간격으로 보간), `IMPLICIT`(경직 문제용 암시적 사다리꼴).
- `ODE.FINAL(...)` — 같은 인자로 마지막 행만.
- `ODE.EQUILIBRIUM(방정식, 추정값, [매개변수])` — 평형점, 고유값, 안정성 분류(안정 마디/나선, 안장점, 중심 등).
- `PDE.HEAT(D, 반응항, 초기분포, x0, x1, nx, 끝시각, dt, [스냅샷 수], [왼쪽 경계], [오른쪽 경계], [매개변수])` — 반응-확산 `u_t = D u_xx + f(u,x,t)`, Crank–Nicolson. 경계는 `"D:값"`(고정값) 또는 `"N:기울기"`(플럭스).
- `PDE.WAVE(c, 초기분포, x0, x1, nx, 끝시각, dt, [스냅샷 수], [매개변수])` — 파동 방정식(고정단).

### 확률·Monte Carlo
`MC.SIM(식, 분포, [n], [시드], [매개변수])`(평균·표준오차·95% 신뢰구간·백분위·P(>0)), `MC.SAMPLES`(표본 열), `MC.HIST`(히스토그램), `MC.PI`, `MC.INTEGRATE(식, 구간, [n])`, `RAND.DIST(분포, n, [시드])`, `BROWNIAN(경로수, 단계, t, [mu], [sigma], [x0], [시드])`.

### 금융공학
`BS.PRICE`, `BS.GREEKS`(델타·감마·베가·세타·로), `BS.IV`(내재 변동성), `BINOMIAL.PRICE`(미국식 가능), `MC.OPTION`(유럽식, `asian_fixings`를 주면 아시아 옵션), `GBM.PATHS`, `VAR.PARAM`·`VAR.MC`·`VAR.HIST`(VaR·CVaR), `FRONTIER`(마코위츠 효율적 투자선), `MAXSHARPE`(접점 포트폴리오, 공매도 금지 선택). 엑셀 재무 함수 `PMT PV FV NPER RATE NPV IRR XNPV XIRR IPMT PPMT`도 함께 씁니다.

### 최적화·해석학
- `OPTIMIZE(목적식, 시작값, [제약], [방법], [매개변수], ["min"|"max"])` — 방법 `NM`(Nelder–Mead), `BFGS`, `GD`, `DE`(차분 진화), `GA`(유전 알고리즘). 제약은 `"x + y <= 10; x*y >= 2"` 또는 한 칸에 하나씩 적은 범위. `0 <= x <= 5` 같은 단순 범위는 상자 경계로 처리합니다.
- `ROOT(식, 추정값 또는 {a,b} 구간, [변수], [매개변수])` — `"cos(x) = x"`처럼 등식도 됩니다.
- `SOLVE.SYSTEM(방정식들, 추정값, [매개변수])` — 비선형 연립방정식(뉴턴법).
- `DERIV(식, 변수, 위치, [차수 1|2])`, `D.SYMBOLIC(식, 변수)`(기호 미분 결과를 텍스트로), `INTEGRATE(식, 변수, a, b)`(적응형 Gauss–Kronrod, `"inf"`·`"-inf"` 가능), `EQ.EVAL(식, [매개변수])`.
- `LP.SOLVE(c, A, 관계, b, ["max"|"min"])` — 2단계 심플렉스, 해·목적값·잠재가격(shadow price).

### 민감도 분석
`SENSITIVITY(식, 기준값, [비율])` — 토네이도 표(각 변수를 ±비율만큼 움직였을 때 출력 범위·탄력성, 영향이 큰 순). `SENS.GRID(식, 기준값, p1, 하한1, 상한1, n1, p2, 하한2, 상한2, n2)` — 두 변수 응답 곡면. `SOBOL(식, 구간, [n], [시드])` — 분산 기반 전역 민감도(1차·전체 지수).

### 통계·회귀·구조
`REGRESS(y, X, [절편], [이름])`(계수·표준오차·t·p값·R²·F), `CURVEFIT(모형식, x, y, 시작값, [변수])`(Levenberg–Marquardt), `DESCRIBE`, `HISTOGRAM`, `TRUSS(절점, 부재)`(2차원 트러스 유한요소: 절점 `x | y | x고정 | y고정 | 하중x | 하중y`, 부재 `절점a | 절점b | 탄성계수 | 단면적`).

## 4시트 STEM 모형 템플릿

`aegis template stem`은 다음 구조의 통합 문서를 만들고 계산합니다(예제는 로트카–볼테라 포식자–피식자 모형).

| 시트 | 역할 |
|---|---|
| `01_Control` | 매개변수(alpha, beta, delta, gamma), 초기값, 끝시각, dt, 풀이 방법 |
| `02_Formula` | 방정식 텍스트와 평형점 식 |
| `03_Data_Buffer` | `=ODE.SOLVE(...)` 결과가 펼쳐지는 시계열 |
| `04_Dashboard` | 최댓값·평균, 평형점과 안정성, 토네이도 민감도 표 |

`--csv 폴더`를 주면 시트마다 CSV를 씁니다. 직접 모형을 만들 때는 [examples/stem_demo.txt](../examples/stem_demo.txt) 형식의 스크립트를 `aegis book 파일`로 실행합니다.
