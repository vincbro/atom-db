| pairs | system | capacity (req/s) | speed-up | API CPU ms/request | router CPU % at capacity |
|---|---|---|---|---|---|
| 1 | push | 4000 | 1.00 | 0.113 (at 3600) | 0 |
| 1 | pull | 3600 | 1.00 | 0.128 (at 3600) | 7 |
| 2 | push | 8000 | 2.00 | 0.132 (at 7200) | 0 |
| 2 | pull | 7200 | 2.00 | 0.133 (at 7200) | 15 |
| 4 | push | 14400 | 3.60 | 0.140 (at 12800) | 0 |
| 4 | pull | 12800 | 3.56 | 0.145 (at 12800) | 27 |
