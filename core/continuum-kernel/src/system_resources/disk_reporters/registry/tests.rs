#![cfg(test)]
    use super::*;

    // what this catches: an admission refused on the reporter budget. The shell's cargo-root
    // grant went through the 100 ms pressure-reporter bound, and on a box at 91% swap one
    // resolution took longer than that: three of Benchy's commands failed outright with
    // "Cargo root resolution is still pending" (M5, 2026-10-16), none of them touching cargo.
    // Deterministic (Cormac on #5112: a zero bound races the first poll): the shared worker
    // is held on a gate the test releases; the reporter bound sees "still pending", and the
    // admission bound, once the gate opens, gets the answer from that same worker.
    #[tokio::test]
    async fn an_admission_waits_its_own_bound_not_the_reporters() {
        let registry = Registry::new(Vec::new()).await;
        let root = tempfile::tempdir().unwrap();
        let key = (root.path().to_path_buf(), PathWork::Resolve);
        let (release, gate) = tokio::sync::oneshot::channel::<Observation>();
        let held = async move { gate.await.map_err(|error| error.to_string()) }.boxed().shared();
        registry.2.lock().insert(key.clone(), (Arc::new(()), held));
        let pending = registry
            .path_work_within(root.path(), PathWork::Resolve, crate::system_resources::disk_pressure::REPORTER_TIMEOUT)
            .await;
        assert!(pending.unwrap_err().contains("still pending"), "the reporter bound is the refusal while the worker is held");
        assert!(registry.2.lock().contains_key(&key), "the held worker is kept, never duplicated");
        let physical = root.path().canonicalize().unwrap();
        release
            .send(Observation { path: physical.clone(), volume: None, empty_custody: None })
            .unwrap();
        let resolved = registry.path_work_within(root.path(), PathWork::Resolve, ADMISSION_BOUND).await.unwrap();
        assert_eq!(resolved.path, physical, "the admission bound gets the same worker's answer once it is free");
        assert!(!registry.2.lock().contains_key(&key), "nothing stays quarantined once it answered");
    }

    // d86: an offline root must neither multiply blocking workers nor hold the
    // registry/durable lock while another volume admits a writer.
    #[tokio::test]
    async fn unavailable_root_reuses_pending_work_without_blocking_other_volume() {
        let registry = Registry::new(Vec::new()).await;
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let unavailable = tempfile::tempdir().unwrap();
        let available = tempfile::tempdir().unwrap();
        let key = (unavailable.path().to_path_buf(), PathWork::Resolve);
        let identity = Arc::new(());
        let (complete, completion) = tokio::sync::oneshot::channel::<Observation>();
        let request = async move { completion.await.map_err(|error| error.to_string()) }
            .boxed()
            .shared();
        registry
            .2
            .lock()
            .insert(key.clone(), (identity.clone(), request.clone()));
        registry.2.lock().insert(
            (unavailable.path().to_path_buf(), PathWork::Observe),
            (identity.clone(), request.clone()),
        );
        let existing_key = (unavailable.path().to_path_buf(), PathWork::ResolveExisting);
        registry.2.lock().insert(existing_key.clone(), (identity.clone(), request));
        registry.0.lock().unresolved_boot.push(TrackedDir::new(
            "cargo-target",
            unavailable.path().to_path_buf(),
        ));
        registry.open_records(adapter.clone()).await.unwrap();
        assert!(
            registry.snapshot().is_empty(),
            "unresolved boot paths are not guessed physical roots"
        );
        for _ in 0..2 {
            assert!(registry
                .admit(unavailable.path())
                .await
                .unwrap_err()
                .contains("still pending"));
            assert!(Arc::ptr_eq(
                &registry.2.lock().get(&key).unwrap().0,
                &identity
            ));
            assert!(registry.path_work(unavailable.path(), PathWork::ResolveExisting)
                .await.unwrap_err().contains("still pending"));
            assert!(Arc::ptr_eq(&registry.2.lock().get(&existing_key).unwrap().0, &identity));
        }
        registry.admit(available.path()).await.unwrap();
        assert_eq!(registry.snapshot().len(), 1);
        assert_eq!(
            registry.2.lock().len(),
            3,
            "the original unresolved requests remain quarantined"
        );
        // Simulate the original filesystem operation becoming available. The
        // existing restore tick consumes the pending configuration and persists it.
        complete
            .send(Observation {
                path: unavailable.path().canonicalize().unwrap(),
                volume: Some(crate::paths::cargo::volume_id(unavailable.path()).unwrap()),
                empty_custody: None,
            })
            .unwrap();
        registry.open_records(adapter.clone()).await.unwrap();
        assert!(registry.0.lock().unresolved_boot.is_empty());
        let restarted = Registry::new(Vec::new()).await;
        restarted.open_records(adapter).await.unwrap();
        assert_eq!(
            restarted.snapshot().len(),
            2,
            "both physical roots survive restart"
        );
    }

    // what this catches (IntelMac, 2026-12-20 to 12-26: no resident had a shell): one stored root nothing here can own keeping
    // every other from being restored, and so every writer on the node refused, on every tick.
    #[tokio::test]
    async fn a_stored_root_nothing_can_own_is_dropped_and_blocks_no_writer() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let (known, stranger, wanted) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let first = Registry::new(Vec::new()).await;
        let (before, beside, beside_kept) = (adapter.clone(), adapter.clone(), adapter.clone());
        first.open_records(before).await.unwrap();
        drop(first.admit(known.path()).await.unwrap());
        let store = OrmStore::<RootRecord>::new(beside).await.unwrap();
        for (class, path) in [("native-build", stranger.path()), ("cargo-target", Path::new("not/absolute"))] {
            let record = RootRecord::new(class, path);
            store.save(uuid::Uuid::parse_str(&record.base.id).unwrap(), &record).await.unwrap();
        }
        let known = known.path().canonicalize().unwrap();
        // rows that will not go either are left out all the same (Codex on #6605); then the same rows, dropped
        let (kept, dropped): (Arc<dyn StorageAdapter>, _) = (Arc::new(crate::orm::gated_adapter::GatedAdapter::keeping_rows(beside_kept)), adapter);
        for (adapter, left) in [(kept, 4), (dropped, 2)] {
            let restarted = Registry::new(Vec::new()).await;
            restarted.open_records(adapter).await.expect("the readable roots are restored");
            assert!(restarted.snapshot().iter().any(|dir| dir.path() == known));
            assert!(restarted.snapshot().iter().all(|dir| dir.path() != stranger.path()), "what nothing can own is not tracked");
            drop(restarted.admit(wanted.path()).await.expect("a writer is admitted"));
            assert_eq!(store.find_all().await.unwrap().len(), left, "the known root, the writer's, and the two unusable rows while they will not go");
        }
    }

    // 5058: retirement must coordinate persistent ownership and the live pool,
    // retain a writer and unknown/replaced volumes, and stay retired on restart.
    #[tokio::test]
    async fn empty_root_retirement_respects_writer_custody_and_native_volume() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let empty = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let unknown = tempfile::tempdir().unwrap();
        let replaced = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("artifact"), b"keep").unwrap();
        let registry = Registry::new(Vec::new()).await;
        registry.open_records(adapter.clone()).await.unwrap();
        let broker = Arc::new(PressureBroker::new(Default::default()));
        registry.0.lock().consumers = Some(Consumers {
            monitor: Weak::new(),
            broker: Arc::downgrade(&broker),
        });
        let hold = registry.admit(empty.path()).await.unwrap();
        drop(registry.admit(other.path()).await.unwrap());
        drop(registry.admit(unknown.path()).await.unwrap());
        drop(registry.admit(replaced.path()).await.unwrap());
        {
            let mut durable = registry.1.lock().await;
            let records = durable.as_mut().unwrap();
            records
                .remember(
                    "cargo-target",
                    &unknown.path().canonicalize().unwrap(),
                    None,
                )
                .await
                .unwrap();
            let volume = crate::paths::cargo::volume_id(replaced.path()).unwrap();
            records
                .remember(
                    "cargo-target",
                    &replaced.path().canonicalize().unwrap(),
                    Some(volume.wrapping_add(1)),
                )
                .await
                .unwrap();
        }
        registry.retire_empty().await.unwrap();
        assert_eq!(
            registry.snapshot().len(),
            4,
            "writer, content and uncertain devices remain owned"
        );
        assert_eq!(broker.snapshot().pools.len(), 4);
        drop(hold);
        // The probe may finish after a new writer entered. The durable transaction
        // must recheck admission, not trust the earlier candidate list.
        let physical = empty.path().canonicalize().unwrap();
        let (complete, completion) = tokio::sync::oneshot::channel::<Observation>();
        registry.2.lock().insert(
            (physical.clone(), PathWork::Empty),
            (
                Arc::new(()),
                async move { completion.await.map_err(|error| error.to_string()) }
                    .boxed()
                    .shared(),
            ),
        );
        let retirement = registry.retire_empty();
        tokio::pin!(retirement);
        assert!(futures::poll!(&mut retirement).is_pending());
        let late = registry.admit(empty.path()).await.unwrap();
        complete
            .send(Observation {
                path: physical.clone(),
                volume: Some(crate::paths::cargo::volume_id(&physical).unwrap()),
                empty_custody: CargoTargetPool::empty_root_custody(&physical)
                    .unwrap()
                    .map(Arc::new),
            })
            .unwrap();
        retirement.await.unwrap();
        assert_eq!(
            registry.snapshot().len(),
            4,
            "a late admission prevents retirement"
        );
        drop(late);
        registry.retire_empty().await.unwrap();
        assert_eq!(registry.snapshot().len(), 3);
        assert_eq!(broker.snapshot().pools.len(), 3);
        assert!(
            empty.path().is_dir(),
            "retiring metadata does not delete a root"
        );
        let restarted = Registry::new(Vec::new()).await;
        restarted.open_records(adapter).await.unwrap();
        assert_eq!(restarted.snapshot().len(), 3);
        assert!(!restarted
            .snapshot()
            .iter()
            .any(|dir| dir.path() == empty.path().canonicalize().unwrap()));
    }

    #[tokio::test]
    async fn writer_admission_is_durable_before_restart_with_changed_configuration() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let old = tempfile::tempdir().unwrap();
        let later = tempfile::tempdir().unwrap();
        let boot = || vec![TrackedDir::new("cargo-target", old.path().to_path_buf())];
        let first = Registry::new(boot()).await;
        assert!(
            first.admit(later.path()).await.is_err(),
            "writes wait for ownership replay"
        );
        // A failed boot open must leave the same owner retryable, not mark an
        // empty catalog ready or require a second registry after disk recovery.
        let unavailable = Arc::new(crate::orm::sqlite::SqliteAdapter::new());
        assert!(first.open_records(unavailable).await.is_err());
        assert!(first.admit(later.path()).await.is_err());
        first.open_records(adapter.clone()).await.unwrap();
        first.admit(later.path()).await.unwrap();
        first.admit(&later.path().join("unused/..")).await.unwrap();
        let citizen = uuid::Uuid::new_v4();
        let observed = first.observe_citizen_target(later.path(), citizen).await.unwrap();
        assert_eq!(observed.citizen(), Some(citizen));
        observed.set_bytes(4096);
        assert_eq!(crate::system_resources::DiskReporter::report(observed.as_ref()).bytes, 0,
            "an already registered generic reporter stops double charging its inclusive parent");
        let in_flight = observed.eviction_custody();
        assert!(first.observe_citizen_target(later.path(), citizen).await.is_err(),
            "a later scan can fail to publish while the restored child remains owned");
        assert_eq!(crate::system_resources::DiskReporter::report(observed.as_ref()).bytes, 0);
        assert_eq!(observed.bytes(), 4096, "broker measurement survives publication failure");
        drop(in_flight);
        assert!(first.observe_citizen_target(later.path(), uuid::Uuid::new_v4()).await.is_err(),
            "a historic target cannot be reassigned to different hands");
        drop(first.admit(later.path()).await.unwrap());
        assert_eq!(observed.citizen(), Some(citizen), "later writer admission preserves resident custody");
        // Cormac's 5058 P2: the actual bounded preparation path must refuse
        // sensitive roots before mkdir, even when lexically hidden behind '..'.
        let home = tempfile::tempdir().unwrap();
        let policy = crate::system_resources::confinement::Confinement::for_caller(
            home.path(),
            &home.path().join(".continuum"),
            "",
            later.path(),
        );
        for forbidden in [
            home.path().to_path_buf(),
            home.path().join("unused/../.local/share/keyrings/derived"),
            home.path().join(".continuum/citizens/peers/other/derived"),
        ] {
            assert!(first
                .path_work(&forbidden, PathWork::Prepare(policy.clone()))
                .await
                .is_err());
        }
        assert!(!home.path().join(".local").exists());
        assert!(!home.path().join(".continuum").exists());
        drop(first);
        let restarted = Registry::new(boot()).await;
        restarted.open_records(adapter).await.unwrap();
        let restored_child = restarted.snapshot().into_iter()
            .find(|dir| dir.path() == later.path().canonicalize().unwrap()).unwrap();
        assert_eq!(restored_child.citizen(), Some(citizen), "restart retains the eviction's hands gate");
        restored_child.set_bytes(4096);
        let eviction = restored_child.eviction_custody();
        assert!(restarted.observe_citizen_target(later.path(), citizen).await.is_err());
        assert_eq!(crate::system_resources::DiskReporter::report(restored_child.as_ref()).bytes, 0,
            "a failed update of an already restored child cannot double charge the inclusive parent");
        assert_eq!(restored_child.bytes(), 4096);
        drop(eviction);
        assert_eq!(
            restarted.snapshot().len(),
            2,
            "a session-only override remains owned when absent from new configuration"
        );
        assert!(restarted
            .snapshot()
            .iter()
            .any(|dir| dir.path() == later.path().canonicalize().unwrap()));
        let broker = PressureBroker::new(Default::default());
        for dir in restarted.snapshot() {
            register_pool(&broker, dir);
        }
        assert_eq!(broker.snapshot().pools.len(), 2);
    }

    #[tokio::test]
    async fn later_writer_roots_keep_legacy_ownership_and_deduplicate_aliases() {
        let legacy = tempfile::tempdir().unwrap();
        let configured = tempfile::tempdir().unwrap();
        let old = TrackedDir::new("cargo-target", legacy.path().to_path_buf());
        let registry = Registry::new(vec![old.clone()]).await;
        let new = registry
            .register(&configured.path().join("target"))
            .await
            .unwrap();
        let alias = registry
            .register(&configured.path().join("unused/../target"))
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&new, &alias));
        assert!(Arc::ptr_eq(
            &registry.snapshot()[0],
            &registry.register(legacy.path()).await.unwrap()
        ));
        assert_eq!(
            registry.snapshot().len(),
            2,
            "scanner must see roots added after boot"
        );
        let broker = PressureBroker::new(Default::default());
        for dir in registry.snapshot() {
            register_pool(&broker, dir);
        }
        assert_eq!(
            broker.snapshot().pools.len(),
            2,
            "same-class roots both retain eviction owners"
        );
    }

    // what this catches: the M5, 2026-12-16: ~60 roots whose directories were long deleted stayed
    // owned, because retirement asked an absent directory for its empty custody, failed, and skipped
    // it forever; every relief pass asked each for room and got 0. A recorded root whose directory is
    // gone retires from the registry, the broker and the durable records.
    #[tokio::test]
    async fn a_root_whose_directory_is_gone_retires() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let gone = tempfile::tempdir().unwrap();
        let root = gone.path().join("cargo-target-finished");
        std::fs::create_dir_all(&root).unwrap();
        let registry = Registry::new(Vec::new()).await;
        registry.open_records(adapter.clone()).await.unwrap();
        let broker = Arc::new(PressureBroker::new(Default::default()));
        registry.0.lock().consumers = Some(Consumers { monitor: Weak::new(), broker: Arc::downgrade(&broker) });
        drop(registry.admit(&root).await.unwrap());
        assert_eq!(registry.snapshot().len(), 1);
        std::fs::remove_dir_all(&root).unwrap();

        registry.retire_empty().await.unwrap();
        assert!(registry.snapshot().is_empty(), "a vanished root owns nothing");
        assert!(broker.snapshot().pools.is_empty(), "and relief no longer asks it");
        let restarted = Registry::new(Vec::new()).await;
        restarted.open_records(adapter).await.unwrap();
        assert!(restarted.snapshot().is_empty(), "retired across a restart");
    }

    // what this catches (card ab539e70; the M5, 2026-12-30): a tree evicted between a build and the command that
    // uses it, and (Codex on #6759) each way the workspace's hold could be lost or left behind. One lock grants
    // writers and the eviction, so every case is decided, never raced.
    #[tokio::test]
    async fn an_eviction_is_granted_only_while_no_command_and_no_open_workspace_holds_the_tree() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let registry = Registry::new(Vec::new()).await;
        registry.open_records(adapter).await.unwrap();
        let (root, other_root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (tree, other) = (root.path().canonicalize().unwrap(), other_root.path().canonicalize().unwrap());
        let (hers, theirs) = (Path::new("/workspace/hers"), Path::new("/workspace/theirs"));
        let held = |commands, workspaces| TreeHeld { commands, workspaces };
        let command = |at: &Path| {
            let (registry, at) = (&registry, at.to_path_buf());
            async move {
                let lease = registry.admit(&at).await.unwrap();
                CargoAdmission { grant: None, before: BuildStamp::read(&at).await, lease }
            }
        };
        let build = |at: &Path, profile: &str| std::fs::create_dir_all(at.join(profile).join("deps")).unwrap();
        registry.workspace_opened(hers);
        registry.workspace_opened(theirs);

        let first = command(&tree).await;
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(1, 0), "a running command holds its tree");
        first.finished_for(hers).await;
        drop(first);
        drop(registry.evicting(&tree).expect("her command built nothing: every shell command is admitted, few build"));

        let first = command(&tree).await;
        build(&tree, "debug");
        first.finished_for(hers).await;
        drop(first);
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 1), "the gap after her build: her workspace holds it");

        // She runs a command against another tree that builds nothing: her built tree stays hers.
        let elsewhere = command(&other).await;
        elsewhere.finished_for(hers).await;
        drop(elsewhere);
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 1), "a no-op elsewhere takes nothing from her");
        drop(registry.evicting(&other).expect("and the tree she built nothing in is not hers"));

        // Their cargo call finds everything fresh: nothing is written, and the tree is theirs as much as hers.
        let warm = command(&tree).await;
        warm.built_for(theirs);
        drop(warm);
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 2), "a fresh build uses the tree");

        // Her last hands are released while her child still runs and builds: it keeps its own hold and, ending,
        // finds no open workspace, so nothing of a dead workspace stays pinned.
        let orphan = command(&tree).await;
        registry.workspace_released(hers);
        build(&tree, "release");
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(1, 1), "the child outlives its workspace: its own hold stands");
        orphan.finished_for(hers).await;
        drop(orphan);
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 1), "a released workspace is not held again by its late child");

        // Two hands on one workspace: the first release keeps its trees, the last gives them back.
        registry.workspace_opened(theirs);
        registry.workspace_released(theirs);
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 1), "other hands on the same root keep its trees");
        registry.workspace_released(theirs);

        let evicting = registry.evicting(&tree).expect("nobody holds it: the eviction is granted");
        assert_eq!(registry.evicting(&tree).unwrap_err(), held(0, 0), "one eviction of a tree at a time");
        let mut writer = Box::pin(registry.admit(&tree));
        assert!(futures::poll!(&mut writer).is_pending(), "a writer arriving under an eviction waits");
        assert!(!registry.0.lock().active.contains_key(&tree), "and holds nothing while it waits");
        drop(registry.admit(&other).await.expect("another tree's writer is admitted meanwhile"));
        drop(evicting);
        drop(writer.await.expect("the eviction's end admits the waiting writer, with no second ask"));
    }

    // what this catches: the stamp is the tree's, not the command's. A shell command overlapping another workspace's
    // build is credited with it: it holds more than it used, never less. Stated so the over-hold is a known cost.
    #[tokio::test]
    async fn a_command_overlapping_anothers_build_is_credited_never_the_builder_missed() {
        let (adapter, _database) = crate::orm::store::fresh_adapter().await;
        let registry = Registry::new(Vec::new()).await;
        registry.open_records(adapter).await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().canonicalize().unwrap();
        let (builder, bystander) = (Path::new("/workspace/builder"), Path::new("/workspace/bystander"));
        registry.workspace_opened(builder);
        registry.workspace_opened(bystander);
        let a = CargoAdmission { grant: None, before: BuildStamp::read(&tree).await, lease: registry.admit(&tree).await.unwrap() };
        let b = CargoAdmission { grant: None, before: BuildStamp::read(&tree).await, lease: registry.admit(&tree).await.unwrap() };
        std::fs::create_dir_all(tree.join("debug/deps")).unwrap();
        b.finished_for(bystander).await;
        a.finished_for(builder).await;
        drop((a, b));
        assert_eq!(registry.evicting(&tree).unwrap_err(), TreeHeld { commands: 0, workspaces: 2 });
        registry.workspace_released(bystander);
        assert_eq!(registry.evicting(&tree).unwrap_err(), TreeHeld { commands: 0, workspaces: 1 }, "the builder's hold does not depend on the bystander's");
    }

    // what this catches: a workspace use begun by a command that built nothing, or missed for one that did. The
    // stamp is `deps`, where a compile renames its output.
    #[tokio::test]
    async fn a_trees_build_stamp_moves_only_when_a_profile_is_built_into() {
        let root = tempfile::tempdir().unwrap();
        let never = BuildStamp::read(root.path()).await;
        std::fs::create_dir_all(root.path().join("debug/deps")).unwrap();
        let made = BuildStamp::read(root.path()).await;
        assert!(made > never, "a first build is a build");
        std::fs::write(root.path().join("debug/note"), b"x").unwrap();
        assert_eq!(BuildStamp::read(root.path()).await, made, "a write beside deps is not a build");
        let deps = root.path().join("debug/deps");
        let later = std::fs::metadata(&deps).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
        std::fs::File::open(&deps).unwrap().set_modified(later).unwrap();
        assert!(BuildStamp::read(root.path()).await > made, "output renamed into deps is a build");
    }
