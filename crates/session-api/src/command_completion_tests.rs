use super::*;

fn jobs() -> CommandJobs {
    CommandJobs::new(
        CommandJobLimits {
            max_running_background: 8,
            retained_finished: 8,
            capture_bytes: 1024,
            foreground_timeout: Duration::from_secs(30),
            background_timeout: None,
        },
        None,
    )
}
fn exited() -> CommandJobStatus {
    CommandJobStatus::Exited {
        code: Some(0),
        success: true,
        signal: None,
    }
}

#[tokio::test]
async fn pending_completions_pin_finish_order_origin_and_unread_output_until_ack() {
    let jobs = jobs();
    let mut changes = jobs.completions_changed();
    let mut ids = Vec::new();
    for i in 1..=12 {
        let job = jobs
            .register(
                format!("job {i}"),
                None,
                CommandJobMode::Background,
                Some(TurnId::new(i)),
            )
            .await
            .unwrap();
        job.append(CommandStream::Stdout, b"unread");
        job.append(CommandStream::Stderr, b"error");
        job.finish(exited()).await;
        job.finish(exited()).await;
        ids.push(job.snapshot().id);
    }
    assert!(changes.has_changed().unwrap());
    assert_eq!(*changes.borrow_and_update(), 12);
    let pending = jobs.pending_completions();
    assert_eq!(pending.len(), 12);
    for (i, completion) in pending.iter().enumerate() {
        assert_eq!(completion.snapshot.id, ids[i]);
        assert_eq!(completion.origin, Some(TurnId::new(i as u64 + 1)));
        assert_eq!(completion.unread_bytes(), (6, 5));
        assert_eq!(completion.peek_unread(), completion.peek_unread());
        assert_eq!(completion.unread_bytes(), (6, 5));
        assert!(jobs.snapshot(&ids[i]).is_ok());
    }
    pending[0].reserve().unwrap().commit();
    assert_eq!(pending[0].unread_bytes(), (0, 0));
    assert_eq!(jobs.pending_completions().len(), 11);
    // Skipped output stays readable even when the finished-job retention is full.
    for completion in &pending[1..] {
        completion.reserve().unwrap().status_only().commit();
    }
    assert!(jobs.pending_completions().is_empty());
    for id in &ids[1..] {
        assert_eq!(jobs.take_unread(id).unwrap().0.head, "unread");
    }
    assert_eq!(jobs.list_model_jobs().len(), 8);
}

#[tokio::test]
async fn explicit_report_and_launch_failure_do_not_leave_completion_work() {
    let jobs = jobs();
    let job = jobs
        .register("done".into(), None, CommandJobMode::Background, None)
        .await
        .unwrap();
    job.finish(exited()).await;
    jobs.take_unread(&job.snapshot().id).unwrap();
    assert!(jobs.pending_completions().is_empty());
    let mut changes = jobs.completions_changed();
    changes.borrow_and_update();
    let failed = jobs
        .register(
            "not launched".into(),
            None,
            CommandJobMode::Background,
            None,
        )
        .await
        .unwrap();
    failed.launch_failed("spawn failed".into()).await;
    assert!(jobs.pending_completions().is_empty());
    assert!(!changes.has_changed().unwrap());
    assert!(jobs.snapshot(&failed.snapshot().id).is_err());
    jobs.close();
    assert!(jobs.job(&job.snapshot().id).is_ok());
    job.finish(exited()).await;
    assert!(jobs.pending_completions().is_empty());
}

#[test]
fn budgets_reject_invalid_limits() {
    let mut limits = jobs().limits();
    assert_eq!(limits.background_capacity().unwrap(), 16);
    limits.max_running_background = usize::MAX;
    assert!(limits.background_capacity().is_err());
    limits.max_running_background = 1;
    limits.capture_bytes = usize::MAX;
    assert!(limits.background_capacity().is_err());
}

#[tokio::test]
async fn bounded_capture_pressure_and_receipt_rollback() {
    for (m, h, c, rounds) in [(8, 8, 1024 * 1024, 32), (2, 1, 64, 1024)] {
        for burst in [1, 2] {
            let jobs = CommandJobs::new(
                CommandJobLimits {
                    max_running_background: m,
                    retained_finished: h,
                    capture_bytes: c,
                    ..jobs().limits()
                },
                None,
            );
            let mut debt = VecDeque::new();
            let mut refusals = 0;
            let data = vec![b'a'; c / 2];
            for _ in 0..rounds {
                for _ in 0..burst {
                    let start =
                        || jobs.register("fill".into(), None, CommandJobMode::Background, None);
                    let job = match start().await {
                        Ok(job) => job,
                        Err(error) => {
                            refusals += 1;
                            assert_eq!(jobs.list_model_jobs().len(), m + h);
                            let id = debt.pop_front().unwrap();
                            assert!(
                                error
                                    .to_string()
                                    .contains(&format!("command_status(id: \"{id}\")"))
                            );
                            let reader = jobs.job(&id).unwrap();
                            let first = reader.read();
                            assert_eq!(first.streams.0.head.as_bytes(), data);
                            assert_eq!(first.streams.1.head.as_bytes(), data);
                            assert!(reader.read().streams.0.is_empty());
                            drop(first);
                            assert_eq!(jobs.take_unread(&id).unwrap().0.head.as_bytes(), data);
                            assert!(jobs.snapshot(&id).is_err());
                            start().await.unwrap()
                        }
                    };
                    job.append(CommandStream::Stdout, &data);
                    job.append(CommandStream::Stderr, &data);
                    assert_eq!(jobs.running_model_jobs().len(), 1);
                    job.finish(exited()).await;
                }
                let pending = jobs.pending_completions();
                assert_eq!(pending.len(), burst);
                for (i, item) in pending.iter().enumerate() {
                    let receipt = item.reserve().unwrap();
                    assert!(item.reserve().is_none());
                    if i == 0 {
                        receipt.commit();
                    } else {
                        receipt.status_only().commit();
                        debt.push_back(item.snapshot.id.clone());
                    }
                    assert!(item.reserve().is_none());
                }
                assert!(jobs.pending_completions().is_empty());
                assert!(jobs.running_model_jobs().is_empty());
                let state = jobs.0.state.lock().unwrap();
                assert!(state.jobs.len() <= if burst == 1 { h } else { m + h });
                let bytes: usize = state
                    .jobs
                    .values()
                    .map(|e| {
                        let r = e.record().lock().unwrap();
                        r.stdout.stored() + r.stderr.stored()
                    })
                    .sum();
                assert_eq!(bytes, state.jobs.len() * c);
            }
            assert_eq!(refusals > 0, burst > 1);
            for id in debt {
                assert_eq!(jobs.take_unread(&id).unwrap().1.head.as_bytes(), data);
            }
            assert_eq!(jobs.list_model_jobs().len(), h);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn last_reservation_is_atomic_between_start_and_move() {
    let jobs = CommandJobs::new(
        CommandJobLimits {
            max_running_background: 2,
            retained_finished: 1,
            ..jobs().limits()
        },
        None,
    );
    for _ in 0..2 {
        let job = jobs
            .register("debt".into(), None, CommandJobMode::Background, None)
            .await
            .unwrap();
        job.append(CommandStream::Stderr, b"owed");
        job.finish(exited()).await;
    }
    let fg = jobs
        .register("fg".into(), None, CommandJobMode::Foreground, None)
        .await
        .unwrap();
    let id = fg.snapshot().id;
    let start = tokio::spawn({
        let jobs = jobs.clone();
        async move {
            jobs.register("start".into(), None, CommandJobMode::Background, None)
                .await
        }
    });
    let moved = jobs.move_to_background(&id);
    let started = start.await.unwrap();
    assert_ne!(started.is_ok(), moved.is_ok());
    assert_eq!(jobs.list_model_jobs().len(), 3);
    if moved.is_err() {
        assert_eq!(fg.snapshot().mode, CommandJobMode::Foreground);
        assert!(fg.deadline().borrow().is_some());
    }
    let extra = jobs
        .register(
            "still foreground".into(),
            None,
            CommandJobMode::Foreground,
            None,
        )
        .await
        .unwrap();
    let before = *extra.deadline().borrow();
    assert!(
        jobs.move_to_background(&extra.snapshot().id)
            .unwrap_err()
            .to_string()
            .contains("retention")
    );
    assert_eq!(*extra.deadline().borrow(), before);
    assert!(extra.terminate_foreground(TerminationOrigin::User));
    started.unwrap_or(fg).launch_failed("rollback".into()).await;
    assert_eq!(jobs.list_model_jobs().len(), 2);
}

#[test]
fn peek_and_consume_preserve_utf8_and_gap_semantics() {
    let mut buffer = StreamBuffer::new(8);
    buffer.append(b"HEAD123456TAIL");
    assert_eq!(buffer.peek_unread(false), buffer.retained());
    assert_eq!(buffer.unread_len(), 14);
    buffer.consume_all();
    assert!(buffer.peek_unread(false).is_empty());
    buffer.append(&[0xe2, 0x82]);
    assert!(buffer.peek_unread(true).is_empty());
    buffer.append(&[0xac]);
    assert_eq!(buffer.peek_unread(true).head, "€");
}
