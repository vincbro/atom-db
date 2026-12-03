// The load every system is measured with: the same requests, in the same mix, at the same
// arrival rate. Run it through bench/run.py, which sets the environment and resets the data.
//
// An open model (constant arrival rate), not a closed one: a slow system must not slow the
// load down, or its capacity would look better than it is. A warm-up scenario runs first at
// the same rate; only the `measure` phase counts towards the thresholds and the report.
//
//   RATE        requests per second (required)
//   BASE_URL    the API, default http://127.0.0.1:3000; several instances separated by commas
//               share the virtual users evenly
//   CUSTOMERS   customers in the seeded data, default 100000
//   WARMUP      default 30s
//   DURATION    the measured part, default 60s
//   WRITE_SHARE share of requests that start a session, default 0.15
//   SUMMARY     path the JSON summary is written to
//   ACKS        when set, log `ack CUSTOMER SESSION` for every write the API acknowledged

import http from 'k6/http';
import { check } from 'k6';

const BASES = (__ENV.BASE_URL || 'http://127.0.0.1:3000').split(',');
const CUSTOMERS = Number(__ENV.CUSTOMERS || 100000);
const RATE = Number(__ENV.RATE);
const WARMUP = __ENV.WARMUP || '30s';
const DURATION = __ENV.DURATION || '60s';
const WRITE_SHARE = Number(__ENV.WRITE_SHARE || 0.15);
const ACKS = Boolean(__ENV.ACKS);

// The shape of the seeded data (crates/atom-api/src/seed.rs): the first 10 customers hold
// 20 percent of the sessions, the next 1 percent of customers hold 30 percent, the rest 50.
// Traffic follows the data, so the hot customers are hot in requests too.
const HOT = Math.min(10, CUSTOMERS);
const WARM = Math.min(Math.floor(CUSTOMERS / 100), CUSTOMERS - HOT);
const HOT_TRAFFIC = 0.2;
const WARM_TRAFFIC = 0.3;

if (!(RATE > 0)) {
  throw new Error('RATE must be a positive number of requests per second');
}

function scenario(phase, startTime, duration) {
  return {
    executor: 'constant-arrival-rate',
    rate: RATE,
    timeUnit: '1s',
    duration,
    startTime,
    preAllocatedVUs: Math.min(Math.max(Math.ceil(RATE / 10), 50), 2000),
    maxVUs: 5000,
    tags: { phase },
  };
}

export const options = {
  scenarios: {
    warmup: scenario('warmup', '0s', WARMUP),
    measure: scenario('measure', WARMUP, DURATION),
  },
  thresholds: {
    'http_req_failed{phase:measure}': ['rate<0.01'],
    'http_req_duration{phase:measure}': ['p(95)<250'],
    // Never fail: they only make k6 report these in the summary, which the report needs
    // to count requests and the arrivals that found no free VU (the system was too slow).
    'http_reqs{phase:measure}': ['count>=0'],
    'dropped_iterations{phase:measure}': ['count>=0'],
  },
  summaryTrendStats: ['avg', 'med', 'p(95)', 'p(99)', 'max'],
  discardResponseBodies: true,
};

function customer() {
  const pick = Math.random();
  if (pick < HOT_TRAFFIC) {
    return 1 + Math.floor(Math.random() * HOT);
  }
  if (pick < HOT_TRAFFIC + WARM_TRAFFIC && WARM > 0) {
    return HOT + 1 + Math.floor(Math.random() * WARM);
  }
  return HOT + WARM + 1 + Math.floor(Math.random() * (CUSTOMERS - HOT - WARM));
}

export default function () {
  const id = customer();
  const pick = Math.random();
  // One instance per virtual user: a user that picked one per request would hold a
  // connection to each, and the load generator runs out of ports.
  const base = BASES[__VU % BASES.length];
  let response;
  if (pick < WRITE_SHARE) {
    // Every customer has a vehicle 1.
    response = http.post(`${base}/customers/${id}/sessions`, JSON.stringify({ vehicle_id: 1 }), {
      headers: { 'Content-Type': 'application/json' },
      tags: { op: 'write' },
      responseType: ACKS ? 'text' : 'none',
    });
    if (ACKS && response.status === 200) {
      console.log(`ack ${id} ${response.json('id')}`);
    }
  } else if (pick < WRITE_SHARE + (1 - WRITE_SHARE) / 2) {
    response = http.get(`${base}/customers/${id}/vehicles`, { tags: { op: 'vehicles' } });
  } else {
    response = http.get(`${base}/customers/${id}/sessions`, { tags: { op: 'sessions' } });
  }
  check(response, { ok: (r) => r.status === 200 });
}

export function handleSummary(data) {
  const path = __ENV.SUMMARY;
  return path ? { [path]: JSON.stringify(data) } : {};
}
