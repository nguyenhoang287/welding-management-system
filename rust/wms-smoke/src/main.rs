use wms_api::WmsApi;
use wms_contract::SignInRequest;

#[tokio::main]
async fn main() {
    let base = std::env::var("WMS_API_URL").unwrap_or_else(|_| "http://127.0.0.1:5233".into());
    let username = std::env::var("WMS_USERNAME").unwrap_or_else(|_| "admin".into());
    let password = std::env::var("WMS_PASSWORD")
        .expect("set WMS_PASSWORD to an authorized test account password");
    let project = std::env::var("WMS_PROJECT").unwrap_or_else(|_| "SAMPLE-20261130".into());

    let api = WmsApi::new(&base).expect("valid API URL");
    let tokens = api
        .sign_in(&SignInRequest {
            username,
            password,
            device_label: Some("Rust parity smoke".into()),
        })
        .await
        .expect("sign in");
    assert_eq!(tokens.role, wms_contract::UserRole::Admin);

    let projects = api.projects().await.expect("projects");
    assert!(
        projects.iter().any(|item| item.code == project),
        "project {project} missing"
    );
    let dashboard = api.dashboard(&project).await.expect("dashboard");
    assert_eq!(dashboard.project_code, project);
    assert!(
        dashboard.pipeline.total_joints > 0,
        "sample project has no joints"
    );
    // The registers the Rust desktop lists. They are read-only, so a smoke run
    // proves the DTO shapes still match without writing anything.
    let materials = api.materials(&project, 1, 5).await.expect("materials");
    assert!(materials.page_size == 5);
    let drawings = api.drawings(&project, 1, 5).await.expect("drawings");
    assert!(drawings.page_size == 5);
    let welders = api.welders(1, 5).await.expect("welders");
    assert!(welders.total >= 0);
    let certificates = api.certificates(1, 5).await.expect("certificates");
    assert!(certificates.total >= 0);

    let production = api.production(&project, 1, 2).await.expect("production");
    assert_eq!(production.items.len(), 2);
    assert!(production.total >= dashboard.pipeline.total_joints);

    let refreshed = api.refresh().await.expect("refresh");
    assert_ne!(refreshed.access_token, tokens.access_token);
    assert_ne!(refreshed.refresh_token, tokens.refresh_token);
    api.logout().await.expect("logout");

    println!(
        "Rust read smoke OK: {} joints, dashboard {}, production page {}, registers m/d/w/c = {}/{}/{}/{}",
        dashboard.pipeline.total_joints,
        dashboard.project_code,
        production.items.len(),
        materials.total,
        drawings.total,
        welders.total,
        certificates.total
    );
}
