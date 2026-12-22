"""Read-only asynchronous Python client for the PrediFi HTTP API."""

from .client import MarketsResource, PoolsResource, PredifiClient, UsersResource
from .errors import (
    PredifiApiError,
    PredifiError,
    PredifiNetworkError,
    PredifiPaginationError,
    PredifiResponseError,
    PredifiValidationError,
    PredifiVersionError,
)
from .instrumentation import (
    ErrorInfo,
    Instrumentation,
    RequestInfo,
    ResponseInfo,
    redact_path,
    redact_query_keys,
)
from .models import (
    ApiIndex,
    ApiVersion,
    HealthResponse,
    LeaderboardEntry,
    LeaderboardResponse,
    MarketPrediction,
    MarketPredictionsPage,
    OutcomeOdds,
    Pool,
    PoolList,
    PoolWithOdds,
    Prediction,
    PredictionHistory,
    ProtocolStats,
)

__version__ = "0.1.0"

__all__ = [
    "ApiIndex",
    "ApiVersion",
    "ErrorInfo",
    "HealthResponse",
    "Instrumentation",
    "LeaderboardEntry",
    "LeaderboardResponse",
    "MarketPrediction",
    "MarketPredictionsPage",
    "MarketsResource",
    "OutcomeOdds",
    "Pool",
    "PoolList",
    "PoolWithOdds",
    "PoolsResource",
    "Prediction",
    "PredictionHistory",
    "PredifiApiError",
    "PredifiClient",
    "PredifiError",
    "PredifiNetworkError",
    "PredifiPaginationError",
    "PredifiResponseError",
    "PredifiValidationError",
    "PredifiVersionError",
    "ProtocolStats",
    "RequestInfo",
    "ResponseInfo",
    "UsersResource",
    "redact_path",
    "redact_query_keys",
]
