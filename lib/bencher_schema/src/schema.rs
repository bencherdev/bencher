// @generated automatically by Diesel CLI.

diesel::table! {
    alert (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        report_id -> Integer,
        threshold_id -> Integer,
        boundary_id -> Integer,
        boundary_limit -> Bool,
        status -> Integer,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    artifact (id) {
        id -> Integer,
        uuid -> Text,
        report_id -> Integer,
        job_execution_id -> Nullable<Integer>,
        iteration -> Integer,
        path -> Text,
        kind -> Text,
        digest -> Text,
        size -> BigInt,
        created -> BigInt,
        evicted -> Nullable<BigInt>,
    }
}

diesel::table! {
    benchmark (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        name -> Text,
        slug -> Text,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    boundary (id) {
        id -> Integer,
        uuid -> Text,
        metric_id -> Integer,
        threshold_id -> Integer,
        model_id -> Integer,
        baseline -> Nullable<Double>,
        lower_limit -> Nullable<Double>,
        lower_level -> Nullable<Double>,
        upper_limit -> Nullable<Double>,
        upper_level -> Nullable<Double>,
    }
}

diesel::table! {
    branch (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        name -> Text,
        slug -> Text,
        head_id -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    changepoint (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        head_id -> Integer,
        testbed_id -> Integer,
        spec_id -> Nullable<Integer>,
        benchmark_id -> Integer,
        variant_id -> Integer,
        measure_id -> Integer,
        metric -> Text,
        version_id -> Integer,
        threshold_id -> Integer,
        model_id -> Integer,
        mean_before -> Double,
        mean_after -> Double,
        stddev_before -> Double,
        stddev_after -> Double,
        pvalue -> Double,
        tstatistic -> Nullable<Double>,
        degrees_of_freedom -> Integer,
        status -> Integer,
        supersedes_id -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    changepoint_pending (id) {
        id -> Integer,
        report_id -> Integer,
        stamp -> BigInt,
        created -> BigInt,
    }
}

diesel::table! {
    changepoint_scan (id) {
        id -> Integer,
        changepoint_id -> Integer,
        mean_before -> Double,
        mean_after -> Double,
        stddev_before -> Double,
        stddev_after -> Double,
        pvalue -> Double,
        tstatistic -> Nullable<Double>,
        degrees_of_freedom -> Integer,
        points_hash -> BigInt,
        created -> BigInt,
    }
}

diesel::table! {
    ci_access (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        user_id -> Integer,
        issuer -> Text,
        repository_id -> BigInt,
        owner_id -> BigInt,
        full_name -> Text,
        proved -> Nullable<BigInt>,
        created -> BigInt,
        last_used -> Nullable<BigInt>,
        ended -> Nullable<BigInt>,
        end_reason -> Nullable<Integer>,
    }
}

diesel::table! {
    ci_token (id) {
        id -> Integer,
        ci_access_id -> Integer,
        token_hash -> Text,
        pull_request -> Nullable<BigInt>,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    commit (id) {
        id -> Integer,
        project_id -> Integer,
        hash -> Text,
        title -> Nullable<Text>,
        created -> BigInt,
    }
}

diesel::table! {
    email_change (id) {
        id -> Integer,
        user_id -> Integer,
        session_id -> Nullable<Integer>,
        email -> Text,
        new_email -> Text,
        secret_hash -> Text,
        created -> BigInt,
        expiration -> BigInt,
        confirmed -> Nullable<BigInt>,
    }
}

diesel::table! {
    head (id) {
        id -> Integer,
        uuid -> Text,
        branch_id -> Integer,
        start_point_id -> Nullable<Integer>,
        idempotency_key -> Nullable<Text>,
        created -> BigInt,
        replaced -> Nullable<BigInt>,
    }
}

diesel::table! {
    head_version (id) {
        id -> Integer,
        head_id -> Integer,
        version_id -> Integer,
    }
}

diesel::table! {
    invite (id) {
        id -> Integer,
        uuid -> Text,
        organization_id -> Integer,
        email -> Text,
        role -> Text,
        inviter_id -> Integer,
        secret_hash -> Text,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    job (id) {
        id -> Integer,
        uuid -> Text,
        organization_id -> Integer,
        project_id -> Integer,
        report_id -> Integer,
        source_ip -> Text,
        spec_id -> Integer,
        config -> Text,
        timeout -> Integer,
        priority -> Integer,
        status -> Integer,
        error -> Nullable<Text>,
        error_code -> Nullable<Integer>,
        runner_id -> Nullable<Integer>,
        claimed -> Nullable<BigInt>,
        started -> Nullable<BigInt>,
        completed -> Nullable<BigInt>,
        last_heartbeat -> Nullable<BigInt>,
        last_billed_minute -> Nullable<Integer>,
        processing_tries -> Integer,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    job_execution (id) {
        id -> Integer,
        uuid -> Text,
        job_id -> Integer,
        report_id -> Integer,
        iteration -> Integer,
        runner_id -> Integer,
        timeout -> Integer,
        status -> Integer,
        output_size -> Nullable<BigInt>,
        sent -> BigInt,
        started -> Nullable<BigInt>,
        ended -> Nullable<BigInt>,
        last_heartbeat -> BigInt,
    }
}

diesel::table! {
    job_callback (job_id) {
        job_id -> Integer,
        request -> Nullable<Binary>,
        state -> Integer,
        attempts -> Integer,
        status -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    job_duration_by_report (report_id) {
        report_id -> Integer,
        job_duration -> Integer,
    }
}

diesel::table! {
    job_github (job_id) {
        job_id -> Integer,
        repository_id -> BigInt,
        head_sha -> Text,
        number -> Nullable<BigInt>,
        ci_id -> Nullable<Text>,
        ci_only_thresholds -> Bool,
        ci_only_on_alert -> Bool,
        check_run_id -> Nullable<BigInt>,
        state -> Integer,
        attempts -> Integer,
        status -> Nullable<Integer>,
        failure -> Nullable<Integer>,
        approval_url -> Nullable<Text>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    license_peak (organization_id, term_end) {
        organization_id -> Integer,
        term_end -> BigInt,
        active_series -> Integer,
        seen -> BigInt,
    }
}

diesel::table! {
    linked_repository (project_id) {
        project_id -> Integer,
        installation_id -> BigInt,
        repository_id -> BigInt,
        full_name -> Text,
        status -> Integer,
        reason -> Nullable<Integer>,
        user_id -> Integer,
        linked -> BigInt,
    }
}

diesel::table! {
    measure (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        name -> Text,
        slug -> Text,
        units -> Text,
        scale -> Text,
        better -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    metric (id) {
        id -> Integer,
        uuid -> Text,
        report_benchmark_id -> Integer,
        measure_id -> Integer,
        name -> Text,
        value -> Double,
    }
}

diesel::table! {
    metric_count_by_report (report_id) {
        report_id -> Integer,
        metric_count -> Integer,
    }
}

diesel::table! {
    model (id) {
        id -> Integer,
        uuid -> Text,
        threshold_id -> Integer,
        test -> Integer,
        min_sample_size -> Nullable<BigInt>,
        max_sample_size -> Nullable<BigInt>,
        window -> Nullable<BigInt>,
        lower_boundary -> Nullable<Double>,
        upper_boundary -> Nullable<Double>,
        significance -> Nullable<Double>,
        confirmations -> Nullable<BigInt>,
        created -> BigInt,
        replaced -> Nullable<BigInt>,
    }
}

diesel::table! {
    oauth_authorization (id) {
        id -> Integer,
        uuid -> Text,
        client_id -> Text,
        client_name -> Text,
        device -> Nullable<Text>,
        redirect_uri -> Text,
        scope -> Text,
        resource -> Text,
        code_challenge -> Text,
        state -> Nullable<Text>,
        nonce -> Nullable<Text>,
        max_age -> Nullable<BigInt>,
        refresh -> Bool,
        user_id -> Nullable<Integer>,
        user_key_id -> Nullable<Integer>,
        auth_time -> Nullable<BigInt>,
        code_hash -> Nullable<Text>,
        grant_id -> Nullable<Integer>,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    oauth_grant (id) {
        id -> Integer,
        uuid -> Text,
        user_id -> Integer,
        user_key_id -> Nullable<Integer>,
        client_id -> Text,
        client_name -> Text,
        device -> Nullable<Text>,
        scope -> Text,
        resource -> Text,
        created -> BigInt,
        modified -> BigInt,
        expiration -> BigInt,
        revoked -> Nullable<BigInt>,
    }
}

diesel::table! {
    oauth_setup (id) {
        id -> Integer,
        authorization -> Text,
        proposal -> Text,
        listening -> Nullable<BigInt>,
        promise -> Integer,
        user_id -> Nullable<Integer>,
        repository -> Nullable<Text>,
        choice -> Nullable<Text>,
        auth_time -> Nullable<BigInt>,
        code_expiration -> Nullable<BigInt>,
        checkout -> Nullable<Text>,
        checkout_organization -> Nullable<Text>,
        project_id -> Nullable<Integer>,
        redeemed -> Nullable<BigInt>,
        denied -> Nullable<BigInt>,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    oauth_token (id) {
        id -> Integer,
        grant_id -> Integer,
        kind -> Integer,
        token_hash -> Text,
        created -> BigInt,
        expiration -> BigInt,
        used -> Nullable<BigInt>,
    }
}

diesel::table! {
    organization (id) {
        id -> Integer,
        uuid -> Text,
        name -> Text,
        slug -> Text,
        license -> Nullable<Text>,
        created -> BigInt,
        modified -> BigInt,
        deleted -> Nullable<BigInt>,
    }
}

diesel::table! {
    organization_role (id) {
        id -> Integer,
        user_id -> Integer,
        organization_id -> Integer,
        role -> Text,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    pending_sign_in (id) {
        id -> Integer,
        uuid -> Text,
        session_id -> Nullable<Integer>,
        email -> Text,
        binding_hash -> Text,
        code_hash -> Text,
        link_hash -> Text,
        tries -> Integer,
        invite_id -> Nullable<Integer>,
        claim -> Nullable<Text>,
        plan -> Nullable<Text>,
        authorization -> Nullable<Text>,
        pin_provider -> Nullable<Integer>,
        pin_account -> Nullable<Text>,
        pin_handle -> Nullable<Text>,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    plan (id) {
        id -> Integer,
        organization_id -> Integer,
        metered_plan -> Nullable<Text>,
        licensed_plan -> Nullable<Text>,
        license -> Nullable<Text>,
        bare_metal_alert -> Integer,
        bare_metal_alert_amount -> Nullable<BigInt>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    plot (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        rank -> BigInt,
        title -> Nullable<Text>,
        lower_value -> Bool,
        upper_value -> Bool,
        lower_boundary -> Bool,
        upper_boundary -> Bool,
        x_axis -> Integer,
        y_axis -> Integer,
        points -> Integer,
        layout -> Nullable<Integer>,
        window -> BigInt,
        parameters -> Nullable<Jsonb>,
        formulas -> Text,
        metrics -> Nullable<Text>,
        hidden -> Nullable<Text>,
        focus -> Nullable<Text>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    plot_benchmark (plot_id, benchmark_id) {
        plot_id -> Integer,
        benchmark_id -> Integer,
        rank -> BigInt,
    }
}

diesel::table! {
    plot_branch (plot_id, branch_id) {
        plot_id -> Integer,
        branch_id -> Integer,
        rank -> BigInt,
    }
}

diesel::table! {
    plot_testbed (plot_id, testbed_id) {
        plot_id -> Integer,
        testbed_id -> Integer,
        rank -> BigInt,
    }
}

diesel::table! {
    project (id) {
        id -> Integer,
        uuid -> Text,
        organization_id -> Integer,
        name -> Text,
        slug -> Text,
        url -> Nullable<Text>,
        visibility -> Integer,
        bmf_version -> Integer,
        created -> BigInt,
        modified -> BigInt,
        deleted -> Nullable<BigInt>,
    }
}

diesel::table! {
    project_key (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        creator_id -> Nullable<Integer>,
        name -> Text,
        key_hash -> Text,
        creation -> BigInt,
        expiration -> BigInt,
        revoked -> Nullable<BigInt>,
    }
}

diesel::table! {
    project_role (id) {
        id -> Integer,
        user_id -> Integer,
        project_id -> Integer,
        role -> Text,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    project_setup (project_id) {
        project_id -> Integer,
        repository -> Nullable<Text>,
        repository_url -> Nullable<Text>,
        repository_id -> Nullable<BigInt>,
        default_branch -> Nullable<Text>,
        directory -> Nullable<Text>,
        push -> Nullable<Bool>,
        agent -> Nullable<Text>,
        user_id -> Integer,
        grant_id -> Nullable<Integer>,
        project_key_id -> Nullable<Integer>,
        key_used -> Nullable<BigInt>,
        wanted -> Nullable<Text>,
        install_requested -> Nullable<BigInt>,
        installed -> Nullable<BigInt>,
        started -> BigInt,
        approved -> BigInt,
        last_request -> Nullable<BigInt>,
        refusal -> Nullable<Text>,
        baseline -> Nullable<BigInt>,
        baseline_report_id -> Nullable<Integer>,
        checked -> Nullable<BigInt>,
        checked_report_id -> Nullable<Integer>,
        closed -> Nullable<BigInt>,
        closed_by -> Nullable<Integer>,
        modified -> BigInt,
    }
}

diesel::table! {
    provider_pin (id) {
        id -> Integer,
        user_id -> Integer,
        provider -> Integer,
        account_id -> Text,
        handle -> Text,
        created -> BigInt,
    }
}

diesel::table! {
    provider_state (id) {
        id -> Integer,
        session_id -> Nullable<Integer>,
        provider -> Integer,
        state_hash -> Text,
        binding_hash -> Text,
        verifier -> Text,
        nonce -> Nullable<Text>,
        invite_id -> Nullable<Integer>,
        claim -> Nullable<Text>,
        plan -> Nullable<Text>,
        authorization -> Nullable<Text>,
        created -> BigInt,
        expiration -> BigInt,
    }
}

diesel::table! {
    report (id) {
        id -> Integer,
        uuid -> Text,
        idempotency_key -> Nullable<Text>,
        user_id -> Nullable<Integer>,
        project_key_id -> Nullable<Integer>,
        ci_access_id -> Nullable<Integer>,
        repository -> Nullable<Text>,
        pull_request -> Nullable<BigInt>,
        project_id -> Integer,
        head_id -> Integer,
        version_id -> Integer,
        testbed_id -> Integer,
        spec_id -> Nullable<Integer>,
        bmf_version -> Nullable<Integer>,
        adapter -> Integer,
        resolved_adapter -> Nullable<Integer>,
        parse_outcome -> Nullable<Integer>,
        start_time -> BigInt,
        end_time -> BigInt,
        created -> BigInt,
    }
}

diesel::table! {
    report_benchmark (id) {
        id -> Integer,
        uuid -> Text,
        report_id -> Integer,
        iteration -> Integer,
        benchmark_id -> Integer,
        variant_id -> Integer,
    }
}

diesel::table! {
    report_warning (id) {
        id -> Integer,
        report_id -> Integer,
        resource -> Integer,
        action -> Integer,
        count -> Integer,
    }
}

diesel::table! {
    runner (id) {
        id -> Integer,
        uuid -> Text,
        name -> Text,
        slug -> Text,
        key_hash -> Text,
        last_heartbeat -> Nullable<BigInt>,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    runner_minute (id) {
        id -> Integer,
        organization_id -> Integer,
        minutes -> Integer,
        created -> BigInt,
    }
}

diesel::table! {
    runner_spec (id) {
        id -> Integer,
        runner_id -> Integer,
        spec_id -> Integer,
    }
}

diesel::table! {
    runner_status (runner_id) {
        runner_id -> Integer,
        availability -> Integer,
        reasons -> Text,
        since -> Nullable<BigInt>,
        health -> Nullable<Text>,
        changed -> BigInt,
    }
}

diesel::table! {
    series_last_seen (testbed_id, benchmark_id, variant_id, measure_id) {
        organization_id -> Integer,
        project_id -> Integer,
        testbed_id -> Integer,
        benchmark_id -> Integer,
        variant_id -> Integer,
        measure_id -> Integer,
        last_seen -> BigInt,
    }
}

diesel::table! {
    server (id) {
        id -> Integer,
        uuid -> Text,
        created -> BigInt,
    }
}

diesel::table! {
    session (id) {
        id -> Integer,
        uuid -> Text,
        user_id -> Integer,
        token_hash -> Text,
        method -> Integer,
        device -> Nullable<Text>,
        created -> BigInt,
        proved -> BigInt,
        last_used -> BigInt,
    }
}

diesel::table! {
    spec (id) {
        id -> Integer,
        uuid -> Text,
        name -> Text,
        slug -> Text,
        os -> Text,
        architecture -> Text,
        sandbox -> Nullable<Text>,
        cpu -> Integer,
        memory -> BigInt,
        disk -> BigInt,
        network -> Bool,
        fallback -> Nullable<BigInt>,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    sso (id) {
        id -> Integer,
        uuid -> Text,
        organization_id -> Integer,
        domain -> Text,
        created -> BigInt,
    }
}

diesel::table! {
    testbed (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        name -> Text,
        slug -> Text,
        spec_id -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    threshold (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        branch_id -> Integer,
        testbed_id -> Integer,
        parameters -> Nullable<Jsonb>,
        measure_id -> Integer,
        metric -> Nullable<Text>,
        model_id -> Nullable<Integer>,
        changepoint_model_id -> Nullable<Integer>,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    token (id) {
        id -> Integer,
        uuid -> Text,
        user_id -> Integer,
        name -> Text,
        jwt_hash -> Text,
        creation -> BigInt,
        expiration -> BigInt,
        last_used -> Nullable<BigInt>,
        revoked -> Nullable<BigInt>,
    }
}

diesel::table! {
    usage_alert (id) {
        id -> Integer,
        organization_id -> Integer,
        kind -> Integer,
        period_start -> BigInt,
        period_end -> BigInt,
        mark -> BigInt,
        facts -> Text,
        created -> BigInt,
    }
}

diesel::table! {
    usage_alert_email (id) {
        id -> Integer,
        usage_alert_id -> Integer,
        user_id -> Integer,
    }
}

diesel::table! {
    user (id) {
        id -> Integer,
        uuid -> Text,
        name -> Text,
        slug -> Text,
        email -> Text,
        email_verified -> Nullable<BigInt>,
        time_zone -> Text,
        digest -> Integer,
        digest_hour -> Integer,
        digest_through -> BigInt,
        usage_alert -> Integer,
        admin -> Bool,
        locked -> Bool,
        created -> BigInt,
        modified -> BigInt,
    }
}

diesel::table! {
    user_key (id) {
        id -> Integer,
        uuid -> Text,
        user_id -> Integer,
        name -> Text,
        key_hash -> Text,
        creation -> BigInt,
        expiration -> BigInt,
        revoked -> Nullable<BigInt>,
    }
}

diesel::table! {
    variant (id) {
        id -> Integer,
        uuid -> Text,
        benchmark_id -> Integer,
        parameters -> Jsonb,
        created -> BigInt,
        modified -> BigInt,
        archived -> Nullable<BigInt>,
    }
}

diesel::table! {
    version (id) {
        id -> Integer,
        uuid -> Text,
        project_id -> Integer,
        number -> Integer,
        hash -> Nullable<Text>,
    }
}

diesel::table! {
    wrong_code (id) {
        id -> Integer,
        email_hash -> Text,
        created -> BigInt,
    }
}

diesel::joinable!(alert -> boundary (boundary_id));
diesel::joinable!(alert -> project (project_id));
diesel::joinable!(alert -> report (report_id));
diesel::joinable!(alert -> threshold (threshold_id));
diesel::joinable!(artifact -> job_execution (job_execution_id));
diesel::joinable!(artifact -> report (report_id));
diesel::joinable!(benchmark -> project (project_id));
diesel::joinable!(boundary -> metric (metric_id));
diesel::joinable!(boundary -> model (model_id));
diesel::joinable!(boundary -> threshold (threshold_id));
diesel::joinable!(branch -> project (project_id));
diesel::joinable!(changepoint -> benchmark (benchmark_id));
diesel::joinable!(changepoint -> head (head_id));
diesel::joinable!(changepoint -> measure (measure_id));
diesel::joinable!(changepoint -> model (model_id));
diesel::joinable!(changepoint -> project (project_id));
diesel::joinable!(changepoint -> spec (spec_id));
diesel::joinable!(changepoint -> testbed (testbed_id));
diesel::joinable!(changepoint -> threshold (threshold_id));
diesel::joinable!(changepoint -> variant (variant_id));
diesel::joinable!(changepoint -> version (version_id));
diesel::joinable!(changepoint_pending -> report (report_id));
diesel::joinable!(changepoint_scan -> changepoint (changepoint_id));
diesel::joinable!(ci_access -> project (project_id));
diesel::joinable!(ci_access -> user (user_id));
diesel::joinable!(ci_token -> ci_access (ci_access_id));
diesel::joinable!(commit -> project (project_id));
diesel::joinable!(email_change -> session (session_id));
diesel::joinable!(email_change -> user (user_id));
diesel::joinable!(head_version -> version (version_id));
diesel::joinable!(invite -> organization (organization_id));
diesel::joinable!(invite -> user (inviter_id));
diesel::joinable!(job -> organization (organization_id));
diesel::joinable!(job -> project (project_id));
diesel::joinable!(job -> report (report_id));
diesel::joinable!(job -> runner (runner_id));
diesel::joinable!(job -> spec (spec_id));
diesel::joinable!(job_callback -> job (job_id));
diesel::joinable!(job_execution -> job (job_id));
diesel::joinable!(job_execution -> report (report_id));
diesel::joinable!(job_execution -> runner (runner_id));
diesel::joinable!(job_duration_by_report -> report (report_id));
diesel::joinable!(job_github -> job (job_id));
diesel::joinable!(license_peak -> organization (organization_id));
diesel::joinable!(linked_repository -> project (project_id));
diesel::joinable!(linked_repository -> user (user_id));
diesel::joinable!(measure -> project (project_id));
diesel::joinable!(metric -> measure (measure_id));
diesel::joinable!(metric -> report_benchmark (report_benchmark_id));
diesel::joinable!(metric_count_by_report -> report (report_id));
diesel::joinable!(oauth_authorization -> oauth_grant (grant_id));
diesel::joinable!(oauth_authorization -> user (user_id));
diesel::joinable!(oauth_authorization -> user_key (user_key_id));
diesel::joinable!(oauth_grant -> user (user_id));
diesel::joinable!(oauth_grant -> user_key (user_key_id));
diesel::joinable!(oauth_setup -> project (project_id));
diesel::joinable!(oauth_setup -> user (user_id));
diesel::joinable!(oauth_token -> oauth_grant (grant_id));
diesel::joinable!(organization_role -> organization (organization_id));
diesel::joinable!(organization_role -> user (user_id));
diesel::joinable!(pending_sign_in -> invite (invite_id));
diesel::joinable!(pending_sign_in -> session (session_id));
diesel::joinable!(plot -> project (project_id));
diesel::joinable!(plot_benchmark -> benchmark (benchmark_id));
diesel::joinable!(plot_benchmark -> plot (plot_id));
diesel::joinable!(plot_branch -> branch (branch_id));
diesel::joinable!(plot_branch -> plot (plot_id));
diesel::joinable!(plot_testbed -> plot (plot_id));
diesel::joinable!(plot_testbed -> testbed (testbed_id));
diesel::joinable!(project -> organization (organization_id));
diesel::joinable!(project_key -> project (project_id));
diesel::joinable!(project_key -> user (creator_id));
diesel::joinable!(project_role -> project (project_id));
diesel::joinable!(project_role -> user (user_id));
diesel::joinable!(project_setup -> oauth_grant (grant_id));
diesel::joinable!(project_setup -> project (project_id));
diesel::joinable!(project_setup -> project_key (project_key_id));
diesel::joinable!(provider_pin -> user (user_id));
diesel::joinable!(provider_state -> invite (invite_id));
diesel::joinable!(provider_state -> session (session_id));
diesel::joinable!(report -> ci_access (ci_access_id));
diesel::joinable!(report -> head (head_id));
diesel::joinable!(report -> project (project_id));
diesel::joinable!(report -> project_key (project_key_id));
diesel::joinable!(report -> spec (spec_id));
diesel::joinable!(report -> testbed (testbed_id));
diesel::joinable!(report -> user (user_id));
diesel::joinable!(report -> version (version_id));
diesel::joinable!(report_benchmark -> benchmark (benchmark_id));
diesel::joinable!(report_benchmark -> report (report_id));
diesel::joinable!(report_benchmark -> variant (variant_id));
diesel::joinable!(report_warning -> report (report_id));
diesel::joinable!(runner_minute -> organization (organization_id));
diesel::joinable!(runner_spec -> runner (runner_id));
diesel::joinable!(runner_spec -> spec (spec_id));
diesel::joinable!(runner_status -> runner (runner_id));
diesel::joinable!(series_last_seen -> benchmark (benchmark_id));
diesel::joinable!(series_last_seen -> measure (measure_id));
diesel::joinable!(series_last_seen -> organization (organization_id));
diesel::joinable!(series_last_seen -> project (project_id));
diesel::joinable!(series_last_seen -> testbed (testbed_id));
diesel::joinable!(series_last_seen -> variant (variant_id));
diesel::joinable!(session -> user (user_id));
diesel::joinable!(sso -> organization (organization_id));
diesel::joinable!(testbed -> project (project_id));
diesel::joinable!(testbed -> spec (spec_id));
diesel::joinable!(threshold -> branch (branch_id));
diesel::joinable!(threshold -> measure (measure_id));
diesel::joinable!(threshold -> project (project_id));
diesel::joinable!(threshold -> testbed (testbed_id));
diesel::joinable!(token -> user (user_id));
diesel::joinable!(usage_alert -> organization (organization_id));
diesel::joinable!(usage_alert_email -> usage_alert (usage_alert_id));
diesel::joinable!(usage_alert_email -> user (user_id));
diesel::joinable!(user_key -> user (user_id));
diesel::joinable!(variant -> benchmark (benchmark_id));
diesel::joinable!(version -> project (project_id));

diesel::allow_tables_to_appear_in_same_query!(
    alert,
    artifact,
    benchmark,
    boundary,
    branch,
    changepoint,
    changepoint_pending,
    changepoint_scan,
    ci_access,
    ci_token,
    commit,
    email_change,
    head,
    head_version,
    invite,
    job,
    job_callback,
    job_execution,
    job_duration_by_report,
    job_github,
    license_peak,
    linked_repository,
    measure,
    metric,
    metric_count_by_report,
    model,
    oauth_authorization,
    oauth_grant,
    oauth_setup,
    oauth_token,
    organization,
    organization_role,
    pending_sign_in,
    plan,
    plot,
    plot_benchmark,
    plot_branch,
    plot_testbed,
    project,
    project_key,
    project_role,
    project_setup,
    provider_pin,
    provider_state,
    report,
    report_benchmark,
    report_warning,
    runner,
    runner_minute,
    runner_spec,
    runner_status,
    series_last_seen,
    server,
    session,
    spec,
    sso,
    testbed,
    threshold,
    token,
    usage_alert,
    usage_alert_email,
    user,
    user_key,
    variant,
    version,
    wrong_code,
);
