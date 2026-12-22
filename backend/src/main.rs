use predifi_backend::{config::Config, secrets::SecretProvider, server::run};

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    let config = Config::from_env().unwrap_or_else(|error| {
        eprintln!("failed to load configuration: {error}");
        std::process::exit(1);
    });

    let manifest = config.runtime_manifest();

    if let Err(error) = manifest.validate() {
        eprintln!("invalid runtime configuration: {error}");
        std::process::exit(1);
    }

    println!(
        "runtime configuration manifest: profile={} required_integrations={:?} feature_gates={:?} degraded_optional_services={:?}",
        manifest.profile,
        manifest.required_integrations,
        manifest.feature_gates,
        manifest.degraded_optional_services,
    );

    let secret_provider = match SecretProvider::from_config(&config).await {
        Ok(provider) => provider,
        Err(error) => {
            eprintln!("failed to initialize workload-identity secret retrieval: {error}");
            std::process::exit(1);
        }
    };

    if let Err(error) = secret_provider.validate().await {
        eprintln!("workload-identity secret retrieval validation failed: {error}");
        std::process::exit(1);
    }

    println!(
        "workload-identity secret retrieval initialized: mode={} rotation_interval_secs={}",
        secret_provider.mode(),
        secret_provider.rotation_interval_secs(),
    );

    run(config).await;
}