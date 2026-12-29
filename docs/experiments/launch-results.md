# Exclusive launch measurements

On the Mac that showed the largest delays in the [0.31.0 comparison](sync-results.md), Fleet sent about 95% fewer request bytes when the agent could prepare the launch script. This measures the data sent to the launch command. SSH framing, the command line, file sync and results are outside this count.

## Did 0.31.0 consistently slow down this Mac?

We repeated the comparison of 0.30.0 and 0.31.0 on the same Mac, using a clean checkout at `5f42a222`. Each series contained six pairs per workload. With `--exclusive`, the median paired change in time to result was −119 ms. With shared slots it was −15 ms. Neither series crossed the per-workload limits. The earlier slowdown did not repeat consistently.

The [offline checker](check-sync.py) did flag the earlier data. On that Mac, time to result rose by 3,188 ms for the manifest and 382 ms for the Rust files in one series. The same check passed on the other Mac in that series. The pooled median for all four Macs had hidden this difference.

## What took time?

A build with submission counters still sent the full script in all eight measured exclusive launches. The median preparation time rounded to 0 ms. Median SSH time was over one second. This timing includes remote admission and the wait for acknowledgement. It cannot isolate network delay from worker activity.

In a control series with the **same executable on both sides**, the median paired change for the Rust workload was −2,345 ms. The checker flagged this as noise. A single short series cannot establish a lasting speedup or prove the cause of the earlier slowdown.

## Comparing the two submission methods

We ran two series on a clean checkout at `9bad1bb6`. The baseline client included submission counters and sent the script. The candidate used a private worker executable built from the same sources as the client. Only the executable path in the client probe and invocation was redirected for the experiment. This kept the installed agent unchanged. Both builds used the pre-release version string 0.31.0. The second series included the final changes to reservation handling.

Each series started on an idle Mac. The [driver](compare-sync.py) alternated the client order, excluded two warmups per series and verified each downloaded result against the local checkout. One workload checked the bytes of `Cargo.toml`. The other checked the list and SHA-256 manifest of 213 Rust files. Both ran with `--exclusive --sync --isolated --no-profile`.

The columns show medians. A paired difference subtracts the script time from the compact time **within each pair** before taking the median. Time to result includes `run --bg` and `wait` and excludes `pull`.

| Series | Pairs | Metric | Script | Compact | Paired difference | Compact lower |
| --- | ---: | --- | ---: | ---: | ---: | ---: |
| First | 8 | Submission (ms) | 1,034.5 | 61.5 | −971 | 7/8 |
| First | 8 | Time to result (s) | 1.425 | 0.457 | −0.973 | 7/8 |
| Second | 16 | Request (bytes) | 25,202 | 1,306.5 | −23,895.5 | 16/16 |
| Second | 16 | Submission (ms) | 1,225.5 | 62 | −1,145 | 16/16 |
| Second | 16 | Sync (ms) | 157.5 | 152.5 | −5 | 9/16 |
| Second | 16 | Time to result (s) | 2.289 | 0.445 | −1.777 | 15/16 |

All 24 candidate runs reported `submit_details.mode=agent`. The baseline reported `script` every time. In the first series, the checker flagged a 279.5 ms median sync increase for the Rust workload. The second series passed all four checks. One Rust run still took 2.26 seconds longer to return a result. The request size reduction was consistent. The timing differences apply to these short tasks on one Mac.

## Repeating the check

Follow [the benchmark instructions](../development.md#compare-sync-and-time-to-result) with the 0.31.0 and 0.31.1 clients. Use a matching 0.31.1 monitor and worker agent, one `--host`, `--reservation exclusive` and `--repeats 8`. The release comparison measures the combined changes. The 0.31.0 client has no submission breakdown, so its mode is `unknown`. Check the 0.31.1 mode counts before interpreting the timings. Run a separate control series with the same binary on both sides.
