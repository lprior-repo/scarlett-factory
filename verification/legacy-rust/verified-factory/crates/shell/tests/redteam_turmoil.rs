#![cfg(feature = "sim")]

use engine::domain::{ControlCmd, ControlError, ControlPlaneEngine};
use rand::{rngs::StdRng, Rng, SeedableRng};
use shell::{
    decode_response, encode_request, run_shard_server, ShardConfig, REQ_FRAME_LEN, RESP_FRAME_LEN,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn send_cmd(
    stream: &mut turmoil::net::TcpStream,
    cmd: ControlCmd,
) -> Result<[u8; RESP_FRAME_LEN], std::io::Error> {
    stream.write_all(&encode_request(cmd)).await?;
    let mut resp = [0u8; RESP_FRAME_LEN];
    stream.read_exact(&mut resp).await?;
    Ok(resp)
}

fn run_attack_suite_seed(seed: u64) -> Result<(), String> {
    let mut sim = turmoil::Builder::new()
        .simulation_duration(Duration::from_secs(60))
        .rng_seed(seed)
        .build();

    // Host: bare-metal shard with tight 4-slot capacity so exhaustion is fast to exercise
    sim.host("control-plane", || async {
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let state = Rc::new(RefCell::new(ControlPlaneEngine::<4>::new()));
                let cfg = ShardConfig {
                    max_concurrent_conns: 32,
                    io_timeout: Duration::from_secs(2),
                };
                let _ = run_shard_server("0.0.0.0:9000", state, cfg).await;
            })
            .await;
        Ok(())
    });

    // Attack 1: Mid-flight partition retry storm (idempotency invariant)
    sim.client("redteam-retry-storm", async move {
        let addr = (turmoil::lookup("control-plane"), 9000);
        let mut observed_slot: Option<u16> = None;
        let mut observed_fence: Option<u64> = None;

        for attempt in 0..4u8 {
            if let Ok(mut stream) = turmoil::net::TcpStream::connect(addr).await {
                let frame = encode_request(ControlCmd::Submit {
                    tenant_id: 7,
                    idem_key: 0xDEAD_BEEF,
                });
                let _ = stream.write_all(&frame).await;

                if attempt == 0 {
                    turmoil::partition("redteam-retry-storm", "control-plane");
                }

                let mut resp = [0u8; RESP_FRAME_LEN];
                if let Ok(Ok(_)) =
                    tokio::time::timeout(Duration::from_millis(500), stream.read_exact(&mut resp))
                        .await
                {
                    let reply = decode_response(&resp)
                        .expect("valid checksummed response")
                        .expect("Submit succeeded");
                    if let Some(prev_slot) = observed_slot {
                        assert_eq!(
                            reply.slot, prev_slot,
                            "IDEMPOTENCY VIOLATION: duplicate slot!"
                        );
                        assert_eq!(
                            reply.fence,
                            observed_fence.unwrap(),
                            "IDEMPOTENCY VIOLATION: fence drifted!"
                        );
                    } else {
                        observed_slot = Some(reply.slot);
                        observed_fence = Some(reply.fence);
                    }
                }

                if attempt == 0 {
                    turmoil::repair("redteam-retry-storm", "control-plane");
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(
            observed_slot.is_some(),
            "Client never succeeded after partition repair"
        );
        Ok(())
    });

    // Attack 2 & 3: Cross-tenant IDOR + Stale-Fence Replay Attack
    sim.client("redteam-idor-and-stale-fence", async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        let addr = (turmoil::lookup("control-plane"), 9000);
        let mut stream = turmoil::net::TcpStream::connect(addr).await?;

        // Submit a fresh job for tenant 7
        let sub_raw = send_cmd(
            &mut stream,
            ControlCmd::Submit {
                tenant_id: 7,
                idem_key: 0xCAFE_0001,
            },
        )
        .await?;
        let sub = decode_response(&sub_raw).unwrap().unwrap();
        let old_fence = sub.fence;

        // Cross-tenant IDOR: tenant 99 attempts Start and Revoke on tenant 7's slot
        for malicious in [
            ControlCmd::Start {
                tenant_id: 99,
                slot: sub.slot,
            },
            ControlCmd::Revoke {
                tenant_id: 99,
                slot: sub.slot,
            },
        ] {
            let r = send_cmd(&mut stream, malicious).await?;
            assert_eq!(
                decode_response(&r),
                Some(Err(ControlError::TenantMismatch)),
                "RBAC BYPASS: cross-tenant command was not rejected with TenantMismatch!"
            );
        }

        // Legitimate owner starts job -> fence advances strictly beyond old_fence
        let start_raw = send_cmd(
            &mut stream,
            ControlCmd::Start {
                tenant_id: 7,
                slot: sub.slot,
            },
        )
        .await?;
        let started = decode_response(&start_raw).unwrap().unwrap();
        assert!(started.fence > old_fence);

        // Stale-fence attack: replay Complete with old_fence (must return StaleFence!)
        let stale_raw = send_cmd(
            &mut stream,
            ControlCmd::Complete {
                tenant_id: 7,
                slot: sub.slot,
                fence: old_fence,
            },
        )
        .await?;
        assert_eq!(
            decode_response(&stale_raw),
            Some(Err(ControlError::StaleFence)),
            "FENCING BYPASS: stale fence accepted!"
        );

        // Cross-tenant Complete with valid fence must still return TenantMismatch
        let cross_complete = send_cmd(
            &mut stream,
            ControlCmd::Complete {
                tenant_id: 99,
                slot: sub.slot,
                fence: started.fence,
            },
        )
        .await?;
        assert_eq!(
            decode_response(&cross_complete),
            Some(Err(ControlError::TenantMismatch))
        );
        Ok(())
    });

    // Attack 4 & 5: Corrupted Checksum, Bad Magic, Truncated Frame & Capacity Exhaustion
    sim.client("redteam-protocol-and-capacity", async move {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let addr = (turmoil::lookup("control-plane"), 9000);

        // 4a. Truncated TCP frame + abrupt disconnect (must not crash server)
        {
            let mut half_stream = turmoil::net::TcpStream::connect(addr).await?;
            half_stream.write_all(&[b'V', b'F', 0, 0, 1]).await?;
            drop(half_stream);
        }

        // 4b. Tampered checksum & bad magic must return BadFrame (status = 255)
        let mut stream = turmoil::net::TcpStream::connect(addr).await?;
        let mut tampered = encode_request(ControlCmd::Submit {
            tenant_id: 1,
            idem_key: 1,
        });
        tampered[23] ^= 0xFF;
        stream.write_all(&tampered).await?;
        let mut resp = [0u8; RESP_FRAME_LEN];
        stream.read_exact(&mut resp).await?;
        assert_eq!(resp[2], 255, "Tampered checksum must yield BadFrame (255)");

        let bad_magic = [0xAAu8; REQ_FRAME_LEN];
        stream.write_all(&bad_magic).await?;
        stream.read_exact(&mut resp).await?;
        assert_eq!(resp[2], 255, "Bad magic must yield BadFrame (255)");

        // 5. Capacity exhaustion: fill remaining slots, then verify CapacityFull
        let mut hit_full = false;
        for k in 100u64..108 {
            let r = send_cmd(
                &mut stream,
                ControlCmd::Submit {
                    tenant_id: 42,
                    idem_key: k,
                },
            )
            .await?;
            if decode_response(&r) == Some(Err(ControlError::CapacityFull)) {
                hit_full = true;
                break;
            }
        }
        assert!(
            hit_full,
            "Expected CapacityFull once 4-slot arena saturates"
        );
        Ok(())
    });

    for tick in 0..800 {
        match sim.step() {
            Ok(true) => return Ok(()),
            Ok(false) => continue,
            Err(e) => {
                return Err(format!(
                    "REDTEAM_SEED={seed} FAILED at tick {tick}: {e}\nReplay with: REDTEAM_SEED={seed} cargo test -p shell --features sim"
                ));
            }
        }
    }
    Ok(())
}

/// Attack 6: Deterministic host bounce/crash recovery at seeded tick.
fn run_bounce_recovery_seed(seed: u64) -> Result<(), String> {
    let mut sim = turmoil::Builder::new()
        .simulation_duration(Duration::from_secs(30))
        .rng_seed(seed ^ 0x55AA_55AA)
        .build();

    sim.host("control-plane", || async {
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async {
                let state = Rc::new(RefCell::new(ControlPlaneEngine::<8>::new()));
                let _ = run_shard_server("0.0.0.0:9000", state, ShardConfig::default()).await;
            })
            .await;
        Ok(())
    });

    sim.client("redteam-bounce-client", async move {
        let addr = (turmoil::lookup("control-plane"), 9000);
        let mut succeeded_after_bounce = false;

        for attempt in 0..6u64 {
            if let Ok(mut stream) = turmoil::net::TcpStream::connect(addr).await {
                if let Ok(resp) = send_cmd(
                    &mut stream,
                    ControlCmd::Submit {
                        tenant_id: 5,
                        idem_key: 500 + attempt,
                    },
                )
                .await
                {
                    if let Some(Ok(_)) = decode_response(&resp) {
                        if attempt >= 3 {
                            succeeded_after_bounce = true;
                            break;
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        assert!(
            succeeded_after_bounce,
            "Host failed to recover and serve traffic after deterministic crash/bounce"
        );
        Ok(())
    });

    let mut step_rng = StdRng::seed_from_u64(seed ^ 0xA5A5_5A5A);
    let bounce_tick: usize = step_rng.random_range(3..15);

    for tick in 0..500 {
        if tick == bounce_tick {
            sim.bounce("control-plane");
        }
        match sim.step() {
            Ok(true) => return Ok(()),
            Ok(false) => continue,
            Err(e) => {
                return Err(format!(
                    "REDTEAM_BOUNCE_SEED={seed} FAILED at tick {tick}: {e}"
                ));
            }
        }
    }
    Ok(())
}

#[test]
fn redteam_swarm_seeded_chaos() {
    if let Ok(single_seed) = std::env::var("REDTEAM_SEED") {
        let seed: u64 = single_seed.parse().expect("valid u64 REDTEAM_SEED");
        run_attack_suite_seed(seed).unwrap_or_else(|e| panic!("{e}"));
        run_bounce_recovery_seed(seed).unwrap_or_else(|e| panic!("{e}"));
        return;
    }

    for seed in 0..32u64 {
        run_attack_suite_seed(seed).unwrap_or_else(|e| panic!("{e}"));
        run_bounce_recovery_seed(seed).unwrap_or_else(|e| panic!("{e}"));
    }
}
