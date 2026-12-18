<<<<<<< HEAD
// Middleware that attaches a unique request ID to every request/response,
// so logs and client reports can be correlated.
=======

>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
use actix_web::dev::{Service, ServiceRequest, ServiceResponse, Transform};
use actix_web::http::header::{HeaderName, HeaderValue};
use actix_web::{Error, HttpMessage};
use futures_util::future::{ok, LocalBoxFuture, Ready};
use std::task::{Context, Poll};
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;
use uuid::Uuid;

<<<<<<< HEAD
/// Factory type registered with `App::wrap(...)`.
/// Actix calls `new_transform` to wrap the inner service with the real middleware.
=======
const REQUEST_ID_HEADER: &str = "X-Request-ID";
const MAX_REQUEST_ID_LENGTH: usize = 128;

>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
pub struct RequestIdMiddleware;

// `Transform` is the "middleware factory" trait: it builds the actual middleware
// service around the next service in the chain (`S`).
impl<S, B> Transform<S, ServiceRequest> for RequestIdMiddleware
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error> + 'static,
    S::Future: 'static,
    B: 'static, // response body type; must be 'static to live in the boxed future
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    type InitError = ();
    type Transform = RequestIdMiddlewareImpl<S>;
    // Construction is synchronous and infallible, so an immediately-ready future is enough
    type Future = Ready<Result<Self::Transform, Self::InitError>>;

    fn new_transform(&self, service: S) -> Self::Future {
        ok(RequestIdMiddlewareImpl { service })
    }
}

/// The actual middleware service; holds the next service in the chain.
pub struct RequestIdMiddlewareImpl<S> {
    service: S,
}

impl<S, B> Service<ServiceRequest> for RequestIdMiddlewareImpl<S>
where
    S: Service<ServiceRequest, Response = ServiceResponse<B>, Error = Error>,
    S::Future: 'static,
    B: 'static,
{
    type Response = ServiceResponse<B>;
    type Error = Error;
    // Boxed so we can return one concrete future type from `call`
    type Future = LocalBoxFuture<'static, Result<Self::Response, Self::Error>>;

    // This middleware has no backpressure of its own, so defer readiness to the inner service
    fn poll_ready(&self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.service.poll_ready(cx)
    }

    fn call(&self, req: ServiceRequest) -> Self::Future {
        // Reuse the client-supplied X-Request-ID if present, non-empty, and valid text;
        // otherwise generate a fresh UUID v4.
        let request_id = req
            .headers()
            .get(REQUEST_ID_HEADER)
            .and_then(|value| value.to_str().ok())
            .filter(|value| is_valid_request_id(value))
            .map(str::to_owned)
            .unwrap_or_else(|| Uuid::new_v4().to_string());

<<<<<<< HEAD
        // Create a tracing span tagged with the request ID for log correlation.
        // NOTE: the guard is dropped when `call` returns, so the span only covers this
        // synchronous part, not the async handling of the request below.
        let span = tracing::info_span!("request", request_id = %request_id);
        let _enter = span.enter();

        // Store the ID in request extensions so handlers/other middleware can read it
=======
        let span = tracing::info_span!(
            "request",
            request_id = %request_id,
            method = %req.method(),
            path = %req.path(),
        );

        // BE-183: parent the request span under a trace derived from the request id
        // so request id and trace id are the same value for UUID ids.
        let _ = span.set_parent(crate::telemetry::request_parent_context(&request_id));
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
        req.extensions_mut().insert(request_id.clone());

        // Start the inner service; it runs when the future below is awaited
        let fut = self.service.call(req);

<<<<<<< HEAD
        Box::pin(async move {
            let mut res = fut.await?;
            // Echo the ID back on the response so clients can quote it in bug reports
            res.headers_mut()
                .insert("X-Request-ID".parse().unwrap(), request_id.parse().unwrap());
            Ok(res)
        })
=======
        Box::pin(
            async move {
                let mut res = fut.await?;

                // HeaderValue::from_str validates the value before insertion.
                if let Ok(value) = HeaderValue::from_str(&request_id) {
                    res.headers_mut().insert(
                        HeaderName::from_static(REQUEST_ID_HEADER.to_ascii_lowercase().leak()),
                        value,
                    );
                }

                Ok(res)
            }
            .instrument(span),
        )
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
    }
}

/// Accept non-empty, bounded, printable ASCII request IDs.
///
/// Restricting characters avoids control characters and newlines in
/// identifiers supplied by external clients.
fn is_valid_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REQUEST_ID_LENGTH
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_' | b'.' | b':')
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{test, web, App, HttpResponse};

    // With no incoming header, the middleware should generate a valid UUID
    #[actix_web::test]
<<<<<<< HEAD
    async fn test_request_id_generated_when_missing() {
        // Minimal app: the middleware plus a handler that just returns 200
        let app = test::init_service(App::new().wrap(RequestIdMiddleware).route(
            "/",
            actix_web::web::get().to(|| async { HttpResponse::Ok() }),
        ))
=======
    async fn generates_request_id_when_missing() {
        let app = test::init_service(
            App::new()
                .wrap(RequestIdMiddleware)
                .route("/", web::get().to(|| async { HttpResponse::Ok().finish() })),
        )
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
        .await;

        let req = test::TestRequest::get().uri("/").to_request();
        let resp = test::call_service(&app, req).await;

<<<<<<< HEAD
        let request_id = resp.headers().get("X-Request-ID");
        assert!(request_id.is_some());
        let id_str = request_id.unwrap().to_str().unwrap();
        assert!(!id_str.is_empty());
        // Should be a valid UUID
        assert!(Uuid::parse_str(id_str).is_ok());
    }

    // A client-supplied ID should be preserved and echoed back unchanged
    #[actix_web::test]
    async fn test_request_id_passed_through() {
        let app = test::init_service(App::new().wrap(RequestIdMiddleware).route(
            "/",
            actix_web::web::get().to(|| async { HttpResponse::Ok() }),
        ))
        .await;

        let req = test::TestRequest::get()
            .uri("/")
            .insert_header(("X-Request-ID", "custom-id-123"))
            .to_request();
        let resp = test::call_service(&app, req).await;

=======
>>>>>>> cc555c29dc3d051162f3d88e97de74e0c910604f
        let request_id = resp
            .headers()
            .get(REQUEST_ID_HEADER)
            .expect("request ID should be returned")
            .to_str()
            .expect("request ID should be valid ASCII");

        assert!(Uuid::parse_str(request_id).is_ok());
    }

    #[actix_web::test]
    async fn preserves_valid_incoming_request_id() {
        let app = test::init_service(
            App::new()
                .wrap(RequestIdMiddleware)
                .route("/", web::get().to(|| async { HttpResponse::Ok().finish() })),
        )
        .await;

        let req = test::TestRequest::get()
            .uri("/")
            .insert_header((REQUEST_ID_HEADER, "custom-id-123"))
            .to_request();

        let resp = test::call_service(&app, req).await;

        let request_id = resp
            .headers()
            .get(REQUEST_ID_HEADER)
            .expect("request ID should be returned")
            .to_str()
            .unwrap();

        assert_eq!(request_id, "custom-id-123");
    }

    // Sanity check: the response always carries the header
    #[actix_web::test]
    async fn replaces_invalid_incoming_request_id() {
        let app = test::init_service(
            App::new()
                .wrap(RequestIdMiddleware)
                .route("/", web::get().to(|| async { HttpResponse::Ok().finish() })),
        )
        .await;

        let req = test::TestRequest::get()
            .uri("/")
            .insert_header((REQUEST_ID_HEADER, "invalid request id"))
            .to_request();

        let resp = test::call_service(&app, req).await;

        let request_id = resp
            .headers()
            .get(REQUEST_ID_HEADER)
            .expect("request ID should be returned")
            .to_str()
            .unwrap();

        assert!(Uuid::parse_str(request_id).is_ok());
    }

    #[actix_web::test]
    async fn exposes_request_id_through_extensions() {
        let app = test::init_service(
            App::new()
                .wrap(RequestIdMiddleware)
                .route(
                    "/",
                    web::get().to(|req: actix_web::HttpRequest| async move {
                        let request_id = req
                            .extensions()
                            .get::<String>()
                            .cloned()
                            .expect("request ID should be available in extensions");

                        HttpResponse::Ok().body(request_id)
                    }),
                ),
        )
        .await;

        let req = test::TestRequest::get().uri("/").to_request();
        let resp = test::call_service(&app, req).await;

        let response_id = test::read_body(resp).await;
        let response_id = std::str::from_utf8(&response_id).unwrap();

        assert!(Uuid::parse_str(response_id).is_ok());
    }
}