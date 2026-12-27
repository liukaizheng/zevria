//! Unified model selections: request settings, scopes and strict resume.
use super::*;
use zevria_foundation::{ReasoningLevel as Level, ServiceTier};
use zevria_model::models::{ModelSelection, SessionModels};
use zevria_session_api::ManagementCommand;
use zevria_session_api::ManagementEvent;

async fn change(
    running: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    mode: SessionMode,
    scope: Scope,
    target: ModelSelection,
    revision: String,
) {
    let role = zevria_model::models::mode_role(mode);
    running
        .running
        .command_sender()
        .send(SessionCommand::Manage(ManagementCommand::Models {
            request_id: "selection".into(),
            request: Request::Select {
                mode,
                scope,
                target: target.clone(),
                revision,
            },
        }))
        .unwrap();
    let response = event(events).await;
    let SessionEvent::Manage(ManagementEvent::ModelsResult { request_id, result }) = response
    else {
        panic!("expected a model selection acknowledgement, got {response:?}");
    };
    assert_eq!(request_id, "selection");
    assert!(
        matches!(result.as_ref(), Result::Changed {
            role: actual, scope: applied_scope, context, reasoning_level, service_tier, ..
        } if *actual == role && *applied_scope == scope && context.profile == target.profile
            && *reasoning_level == target.reasoning_level && *service_tier == target.service_tier),
        "{result:?}"
    );
}

async fn turn_body(
    running: &runtime::StartedSession,
    events: &mut SessionEventReceiver,
    server: &mut Server,
    mode: SessionMode,
    text: &str,
) -> Value {
    let role = zevria_model::models::mode_role(mode);
    let context = &running.restored.model_contexts[role.index()];
    running
        .running
        .command_sender()
        .send(SessionCommand::Turn(
            zevria_session_api::TurnCommand::Submit {
                behavior: zevria_foundation::RequestBehavior::Standard,
                mode,
                text: text.into(),
                references: Vec::new(),
            },
        ))
        .unwrap();
    completed(events, &context.profile, mode, context.input_token_limit).await;
    server
        .expect(&context.profile.provider, &context.profile.model)
        .await
}

#[tokio::test]
async fn native_worker_resume_rejects_removed_reasoning_without_mutation_or_provider_traffic() {
    let mut server = Server::new().await;
    let fixture = Fixture::new(&server.url);
    let workspace = std::fs::canonicalize(fixture.directory.path()).unwrap();
    let execution = zevria_acp::ExecutionProfile::EnsembleWorker;
    let directory = runtime::sessions_dir(&workspace, execution);
    let mut writer = TranscriptWriter::create_with_id(&directory, "worker-reasoning").unwrap();
    let selections = SessionModels::new(
        ModelSelection::new(ModelProfileRef::new("p", "old"), Level::Medium),
        ModelSelection::new(ModelProfileRef::new("p", "new/with:separators"), Level::Max),
    )
    .unwrap();
    writer
        .rewrite(&[
            TranscriptItem::SessionModels(Box::new(selections)),
            TranscriptItem::Message(zevria_foundation::message::Message::user(
                "saved worker prompt",
            )),
        ])
        .unwrap();
    let path = writer.path().to_path_buf();
    drop(writer);
    let before = std::fs::read(&path).unwrap();
    let error = match runtime::start_session_with_profile(
        &fixture.config,
        &workspace,
        runtime::SessionStart::Resume(path.clone()),
        execution,
    )
    .await
    {
        Ok(_) => panic!("unsupported saved reasoning was silently substituted"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("saved reasoning level max"), "{error}");
    assert!(error.contains("Restore") && error.contains("new session"));
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert!(server.requests.try_recv().is_err());
}

#[tokio::test]
async fn unified_reasoning_scopes_all_modes_resume_exactly_and_reject_removed_levels() {
    for mode in SessionMode::ALL {
        for scope in [Scope::SessionOnly, Scope::SessionAndDefault] {
            let mut server = Server::new().await;
            let fixture = Fixture::new(&server.url);
            let ordinary = std::fs::read(&fixture.path).unwrap();
            let model_bytes = std::fs::read(&fixture.models_path).unwrap();
            let revision_before = revision(&load(&fixture.path).unwrap()).unwrap();
            let mut running = fixture
                .start(runtime::SessionStart::New {
                    inherited_models: None,
                })
                .await;
            let role = zevria_model::models::mode_role(mode);
            let context = running.restored.model_contexts[role.index()].clone();
            let initial = running.restored.reasoning_levels;
            let path = running.restored.transcript_path.clone();
            let mut events = running.running.take_event_receiver().unwrap();
            change(
                &running,
                &mut events,
                mode,
                scope,
                ModelSelection::new(context.profile.clone(), Level::High),
                revision_before.clone(),
            )
            .await;
            assert_eq!(std::fs::read(&fixture.models_path).unwrap(), model_bytes);
            assert!(
                !path.exists(),
                "reasoning selection alone must not save a new session"
            );
            if scope == Scope::SessionOnly {
                assert_eq!(std::fs::read(&fixture.path).unwrap(), ordinary);
                assert_eq!(
                    revision(&load(&fixture.path).unwrap()).unwrap(),
                    revision_before
                );
            } else {
                assert_ne!(
                    revision(&load(&fixture.path).unwrap()).unwrap(),
                    revision_before
                );
                let config = load(&fixture.path).unwrap();
                for other in ModelRole::ALL {
                    assert_eq!(
                        config.modes().for_role(other).reasoning_level,
                        if other == role {
                            Level::High
                        } else {
                            initial[other.index()]
                        }
                    );
                }
            }
            let request = turn_body(
                &running,
                &mut events,
                &mut server,
                mode,
                "persist this session",
            )
            .await;
            assert_eq!(request["reasoning"]["effort"], "high");
            let saved = transcript::load_report(&path).unwrap();
            assert_eq!(
                saved
                    .session_models()
                    .unwrap()
                    .unwrap()
                    .reasoning_for_mode(mode),
                Level::High
            );
            running.running.shutdown().await.unwrap();
            let resumed = fixture
                .start(runtime::SessionStart::Resume(path.clone()))
                .await;
            for other in ModelRole::ALL {
                assert_eq!(
                    resumed.restored.reasoning_levels[other.index()],
                    if other == role {
                        Level::High
                    } else {
                        initial[other.index()]
                    }
                );
            }
            resumed.running.shutdown().await.unwrap();
            let fresh = fixture
                .start(runtime::SessionStart::New {
                    inherited_models: None,
                })
                .await;
            assert_eq!(
                fresh.restored.reasoning_levels[role.index()],
                if scope == Scope::SessionOnly {
                    initial[role.index()]
                } else {
                    Level::High
                }
            );
            fresh.running.shutdown().await.unwrap();

            // Later config reasoning defaults cannot retarget an existing root.
            let mut config: toml::Table =
                toml::from_str(&std::fs::read_to_string(&fixture.path).unwrap()).unwrap();
            config["modes"][role.name()]["reasoning_level"] = "low".into();
            std::fs::write(&fixture.path, toml::to_string(&config).unwrap()).unwrap();
            let resumed = fixture
                .start(runtime::SessionStart::Resume(path.clone()))
                .await;
            assert_eq!(resumed.restored.reasoning_levels[role.index()], Level::High);
            resumed.running.shutdown().await.unwrap();

            let mut models: Value = serde_json::from_slice(&model_bytes).unwrap();
            models["providers"][&context.profile.provider]["models"][&context.profile.model]["reasoning_levels"] =
                json!(["low", "medium"]);
            std::fs::write(
                &fixture.models_path,
                serde_json::to_string_pretty(&models).unwrap(),
            )
            .unwrap();
            let saved_bytes = std::fs::read(&path).unwrap();
            let error = match runtime::start_session(
                &fixture.config,
                fixture.directory.path(),
                runtime::SessionStart::Resume(path.clone()),
            )
            .await
            {
                Ok(_) => panic!("unsupported saved reasoning was silently substituted"),
                Err(error) => format!("{error:#}"),
            };
            assert!(error.contains("saved reasoning level high"), "{error}");
            assert!(error.contains("no fallback is applied"), "{error}");
            assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
            assert!(
                server.requests.try_recv().is_err(),
                "management and restoration must not call a provider"
            );
        }
    }
}

#[tokio::test]
async fn service_tier_scopes_reach_the_wire_and_resume_rejects_a_removed_tier() {
    for mode in SessionMode::ALL {
        for scope in [Scope::SessionOnly, Scope::SessionAndDefault] {
            let mut server = Server::new().await;
            let fixture = Fixture::new(&server.url);
            let mut catalog: Value =
                serde_json::from_slice(&std::fs::read(&fixture.models_path).unwrap()).unwrap();
            catalog["providers"]["p"]["service_tiers"] = json!(["flex", "priority"]);
            let catalog_bytes = serde_json::to_vec_pretty(&catalog).unwrap();
            std::fs::write(&fixture.models_path, &catalog_bytes).unwrap();
            let config_bytes = std::fs::read(&fixture.path).unwrap();
            let revision_before = revision(&load(&fixture.path).unwrap()).unwrap();

            let mut running = fixture
                .start(runtime::SessionStart::New {
                    inherited_models: None,
                })
                .await;
            let role = zevria_model::models::mode_role(mode);
            let initial = running.restored.service_tiers;
            assert_eq!(initial, [None; ModelRole::COUNT]);
            let path = running.restored.transcript_path.clone();
            let target = ModelSelection::new(
                running.restored.model_contexts[role.index()]
                    .profile
                    .clone(),
                running.restored.reasoning_levels[role.index()],
            )
            .with_service_tier(Some(ServiceTier::Priority));
            let mut events = running.running.take_event_receiver().unwrap();
            change(
                &running,
                &mut events,
                mode,
                scope,
                target.clone(),
                revision_before.clone(),
            )
            .await;
            assert!(
                !path.exists(),
                "selection alone must not save a new session"
            );
            assert_eq!(std::fs::read(&fixture.models_path).unwrap(), catalog_bytes);

            let mut expected_default = initial;
            if scope == Scope::SessionAndDefault {
                expected_default[role.index()] = target.service_tier;
            } else {
                assert_eq!(std::fs::read(&fixture.path).unwrap(), config_bytes);
            }
            let config = load(&fixture.path).unwrap();
            assert_eq!(
                revision(&config).unwrap() == revision_before,
                scope == Scope::SessionOnly
            );
            for other in ModelRole::ALL {
                assert_eq!(
                    config.modes().for_role(other).service_tier,
                    expected_default[other.index()]
                );
            }

            let request = turn_body(
                &running,
                &mut events,
                &mut server,
                mode,
                "Persist this tier",
            )
            .await;
            assert_eq!(request["service_tier"], "priority");
            let report = transcript::load_report(&path).unwrap();
            let saved = report.session_models().unwrap().unwrap();
            assert_eq!(saved.for_mode(mode), &target);
            let other_mode = SessionMode::ALL
                .into_iter()
                .find(|&other| other != mode)
                .unwrap();
            assert_eq!(saved.for_mode(other_mode).service_tier, None);
            running.running.shutdown().await.unwrap();

            let mut fresh = fixture
                .start(runtime::SessionStart::New {
                    inherited_models: None,
                })
                .await;
            assert_eq!(fresh.restored.service_tiers, expected_default);
            let mut events = fresh.running.take_event_receiver().unwrap();
            let request = turn_body(
                &fresh,
                &mut events,
                &mut server,
                mode,
                "Use the global tier",
            )
            .await;
            if scope == Scope::SessionOnly {
                assert!(request.get("service_tier").is_none(), "{request:?}");
            } else {
                assert_eq!(request["service_tier"], "priority");
            }
            fresh.running.shutdown().await.unwrap();

            // Give resume a different, valid global tier. It must use the saved tier.
            let mut assignments: toml::Table =
                toml::from_str(&std::fs::read_to_string(&fixture.path).unwrap()).unwrap();
            assignments["modes"][role.name()]
                .as_table_mut()
                .unwrap()
                .insert("service_tier".into(), "flex".into());
            std::fs::write(&fixture.path, toml::to_string(&assignments).unwrap()).unwrap();
            let mut resumed = fixture
                .start(runtime::SessionStart::Resume(path.clone()))
                .await;
            let mut expected_saved = initial;
            expected_saved[role.index()] = target.service_tier;
            assert_eq!(resumed.restored.service_tiers, expected_saved);
            let mut events = resumed.running.take_event_receiver().unwrap();
            let request = turn_body(
                &resumed,
                &mut events,
                &mut server,
                mode,
                "Use the saved tier",
            )
            .await;
            assert_eq!(request["service_tier"], "priority");
            resumed.running.shutdown().await.unwrap();

            catalog["providers"]["p"]["service_tiers"] = json!(["flex"]);
            std::fs::write(
                &fixture.models_path,
                serde_json::to_vec_pretty(&catalog).unwrap(),
            )
            .unwrap();
            assert_eq!(
                load(&fixture.path)
                    .unwrap()
                    .modes()
                    .for_role(role)
                    .service_tier,
                Some(ServiceTier::Flex)
            );
            let saved_bytes = std::fs::read(&path).unwrap();
            let error = match runtime::start_session(
                &fixture.config,
                fixture.directory.path(),
                runtime::SessionStart::Resume(path.clone()),
            )
            .await
            {
                Ok(_) => panic!("unsupported saved service tier was silently substituted"),
                Err(error) => format!("{error:#}"),
            };
            assert!(
                error.contains(&format!(
                    "saved selection: service_tier priority is unsupported for {}",
                    target.profile
                )),
                "{error}"
            );
            assert!(
                error.contains("Restore this tier in models.jsonc")
                    && error.contains("no fallback is applied"),
                "{error}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), saved_bytes);
            assert!(
                server.requests.try_recv().is_err(),
                "tier selection and restoration must not generate extra provider requests"
            );
        }
    }
}
