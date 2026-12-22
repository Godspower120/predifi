"""Typed response models for the read-only endpoints this client covers.

Models are frozen dataclasses built with ``from_dict``. Unknown keys are
ignored so additive server changes never break callers; a missing or mistyped
documented field raises :class:`PredifiResponseError`.
"""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any, Dict, List, Mapping, Optional, Tuple, Type, TypeVar, Union

from .errors import PredifiResponseError

T = TypeVar("T")

_NUMBER: Tuple[Type[Any], ...] = (int, float)


def _read(
    data: Mapping[str, Any],
    key: str,
    kinds: Tuple[Type[Any], ...],
    model: str,
    *,
    optional: bool = False,
) -> Any:
    value = data.get(key)
    if value is None:
        if optional:
            return None
        raise PredifiResponseError("{}.{} is missing".format(model, key))
    # bool is an int subclass; never accept it where a number is documented.
    if isinstance(value, bool) and bool not in kinds:
        raise PredifiResponseError("{}.{} has an unexpected type".format(model, key))
    if not isinstance(value, kinds):
        raise PredifiResponseError(
            "{}.{} has unexpected type {}".format(model, key, type(value).__name__)
        )
    return value


def _obj(data: Any, model: str) -> Mapping[str, Any]:
    if not isinstance(data, dict):
        raise PredifiResponseError("{} must be a JSON object".format(model))
    return data


def _list(data: Mapping[str, Any], key: str, model: str) -> List[Any]:
    return _read(data, key, (list,), model)


@dataclass(frozen=True)
class OutcomeOdds:
    outcome: int
    stake: float
    odds: float

    @classmethod
    def from_dict(cls, data: Any) -> "OutcomeOdds":
        d = _obj(data, "OutcomeOdds")
        return cls(
            outcome=_read(d, "outcome", (int,), "OutcomeOdds"),
            stake=_read(d, "stake", _NUMBER, "OutcomeOdds"),
            odds=_read(d, "odds", _NUMBER, "OutcomeOdds"),
        )


@dataclass(frozen=True)
class Pool:
    pool_id: int
    name: str
    category: str
    total_stake: float
    #: Unix seconds or an ISO-8601 string, depending on the endpoint.
    end_time: Union[int, str]
    created_at: str
    state: str
    creator: str
    token: Optional[str] = None
    result: Optional[str] = None
    tags: Optional[List[str]] = None

    @classmethod
    def from_dict(cls, data: Any) -> "Pool":
        d = _obj(data, "Pool")
        return cls(**_pool_fields(d))


def _pool_fields(d: Mapping[str, Any]) -> Dict[str, Any]:
    return dict(
        pool_id=_read(d, "pool_id", (int,), "Pool"),
        name=_read(d, "name", (str,), "Pool"),
        category=_read(d, "category", (str,), "Pool"),
        total_stake=_read(d, "total_stake", _NUMBER, "Pool"),
        end_time=_read(d, "end_time", (int, str), "Pool"),
        created_at=_read(d, "created_at", (str,), "Pool"),
        state=_read(d, "state", (str,), "Pool"),
        creator=_read(d, "creator", (str,), "Pool"),
        token=_read(d, "token", (str,), "Pool", optional=True),
        result=_read(d, "result", (str,), "Pool", optional=True),
        tags=_read(d, "tags", (list,), "Pool", optional=True),
    )


@dataclass(frozen=True)
class PoolWithOdds(Pool):
    odds: Tuple[OutcomeOdds, ...] = ()

    @classmethod
    def from_dict(cls, data: Any) -> "PoolWithOdds":
        d = _obj(data, "PoolWithOdds")
        return cls(
            odds=tuple(OutcomeOdds.from_dict(o) for o in _list(d, "odds", "PoolWithOdds")),
            **_pool_fields(d),
        )


@dataclass(frozen=True)
class PoolList:
    pools: Tuple[Pool, ...]
    total: int
    limit: int
    offset: int
    status: str
    sort_by: str
    category: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Any) -> "PoolList":
        d = _obj(data, "PoolList")
        return cls(
            pools=tuple(Pool.from_dict(p) for p in _list(d, "pools", "PoolList")),
            total=_read(d, "total", (int,), "PoolList"),
            limit=_read(d, "limit", (int,), "PoolList"),
            offset=_read(d, "offset", (int,), "PoolList"),
            status=_read(d, "status", (str,), "PoolList"),
            sort_by=_read(d, "sort_by", (str,), "PoolList"),
            category=_read(d, "category", (str,), "PoolList", optional=True),
        )


@dataclass(frozen=True)
class MarketPrediction:
    id: int
    pool_id: int
    user_address: str
    outcome: int
    amount: float
    created_at: str

    @classmethod
    def from_dict(cls, data: Any) -> "MarketPrediction":
        d = _obj(data, "MarketPrediction")
        return cls(
            id=_read(d, "id", (int,), "MarketPrediction"),
            pool_id=_read(d, "pool_id", (int,), "MarketPrediction"),
            user_address=_read(d, "user_address", (str,), "MarketPrediction"),
            outcome=_read(d, "outcome", (int,), "MarketPrediction"),
            amount=_read(d, "amount", _NUMBER, "MarketPrediction"),
            created_at=_read(d, "created_at", (str,), "MarketPrediction"),
        )


@dataclass(frozen=True)
class MarketPredictionsPage:
    market_id: int
    predictions: Tuple[MarketPrediction, ...]
    limit: int
    next_cursor: Optional[str] = None
    total: Optional[int] = None

    @classmethod
    def from_dict(cls, data: Any) -> "MarketPredictionsPage":
        d = _obj(data, "MarketPredictionsPage")
        return cls(
            market_id=_read(d, "market_id", (int,), "MarketPredictionsPage"),
            predictions=tuple(
                MarketPrediction.from_dict(p) for p in _list(d, "predictions", "MarketPredictionsPage")
            ),
            limit=_read(d, "limit", (int,), "MarketPredictionsPage"),
            next_cursor=_read(d, "next_cursor", (str,), "MarketPredictionsPage", optional=True),
            total=_read(d, "total", (int,), "MarketPredictionsPage", optional=True),
        )


@dataclass(frozen=True)
class Prediction:
    pool_id: int
    pool_name: str
    outcome: int
    amount: float
    created_at: str
    pool_result: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Any) -> "Prediction":
        d = _obj(data, "Prediction")
        return cls(
            pool_id=_read(d, "pool_id", (int,), "Prediction"),
            pool_name=_read(d, "pool_name", (str,), "Prediction"),
            outcome=_read(d, "outcome", (int,), "Prediction"),
            amount=_read(d, "amount", _NUMBER, "Prediction"),
            created_at=_read(d, "created_at", (str,), "Prediction"),
            pool_result=_read(d, "pool_result", (str,), "Prediction", optional=True),
        )


@dataclass(frozen=True)
class PredictionHistory:
    address: str
    predictions: Tuple[Prediction, ...]
    limit: int
    offset: int

    @classmethod
    def from_dict(cls, data: Any) -> "PredictionHistory":
        d = _obj(data, "PredictionHistory")
        return cls(
            address=_read(d, "address", (str,), "PredictionHistory"),
            predictions=tuple(
                Prediction.from_dict(p) for p in _list(d, "predictions", "PredictionHistory")
            ),
            limit=_read(d, "limit", (int,), "PredictionHistory"),
            offset=_read(d, "offset", (int,), "PredictionHistory"),
        )


@dataclass(frozen=True)
class LeaderboardEntry:
    user_address: str
    rank: int
    total_volume: Optional[float] = None
    prediction_count: Optional[int] = None
    total_winnings: Optional[float] = None
    winning_predictions: Optional[int] = None
    total_predictions: Optional[int] = None
    win_rate: Optional[float] = None

    @classmethod
    def from_dict(cls, data: Any) -> "LeaderboardEntry":
        d = _obj(data, "LeaderboardEntry")
        m = "LeaderboardEntry"
        return cls(
            user_address=_read(d, "user_address", (str,), m),
            rank=_read(d, "rank", (int,), m),
            total_volume=_read(d, "total_volume", _NUMBER, m, optional=True),
            prediction_count=_read(d, "prediction_count", (int,), m, optional=True),
            total_winnings=_read(d, "total_winnings", _NUMBER, m, optional=True),
            winning_predictions=_read(d, "winning_predictions", (int,), m, optional=True),
            total_predictions=_read(d, "total_predictions", (int,), m, optional=True),
            win_rate=_read(d, "win_rate", _NUMBER, m, optional=True),
        )


@dataclass(frozen=True)
class LeaderboardResponse:
    leaderboard: Tuple[LeaderboardEntry, ...]
    rank_by: str
    limit: int
    offset: int
    period: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Any) -> "LeaderboardResponse":
        d = _obj(data, "LeaderboardResponse")
        m = "LeaderboardResponse"
        return cls(
            leaderboard=tuple(LeaderboardEntry.from_dict(e) for e in _list(d, "leaderboard", m)),
            rank_by=_read(d, "rank_by", (str,), m),
            limit=_read(d, "limit", (int,), m),
            offset=_read(d, "offset", (int,), m),
            period=_read(d, "period", (str,), m, optional=True),
        )


@dataclass(frozen=True)
class HealthResponse:
    status: str
    version: Optional[str] = None
    service: Optional[str] = None

    @classmethod
    def from_dict(cls, data: Any) -> "HealthResponse":
        d = _obj(data, "HealthResponse")
        return cls(
            status=_read(d, "status", (str,), "HealthResponse"),
            version=_read(d, "version", (str,), "HealthResponse", optional=True),
            service=_read(d, "service", (str,), "HealthResponse", optional=True),
        )


@dataclass(frozen=True)
class ApiVersion:
    version: str
    status: str

    @classmethod
    def from_dict(cls, data: Any) -> "ApiVersion":
        d = _obj(data, "ApiVersion")
        return cls(
            version=_read(d, "version", (str,), "ApiVersion"),
            status=_read(d, "status", (str,), "ApiVersion"),
        )


@dataclass(frozen=True)
class ApiIndex:
    name: str
    version: str
    status: str
    versions: Tuple[ApiVersion, ...] = ()

    @classmethod
    def from_dict(cls, data: Any) -> "ApiIndex":
        d = _obj(data, "ApiIndex")
        versions = _read(d, "versions", (list,), "ApiIndex", optional=True) or []
        return cls(
            name=_read(d, "name", (str,), "ApiIndex"),
            version=_read(d, "version", (str,), "ApiIndex"),
            status=_read(d, "status", (str,), "ApiIndex"),
            versions=tuple(ApiVersion.from_dict(v) for v in versions),
        )


@dataclass(frozen=True)
class ProtocolStats:
    total_value_locked: float
    total_bets: int
    total_pools: int

    @classmethod
    def from_dict(cls, data: Any) -> "ProtocolStats":
        d = _obj(data, "ProtocolStats")
        return cls(
            total_value_locked=_read(d, "total_value_locked", _NUMBER, "ProtocolStats"),
            total_bets=_read(d, "total_bets", (int,), "ProtocolStats"),
            total_pools=_read(d, "total_pools", (int,), "ProtocolStats"),
        )
