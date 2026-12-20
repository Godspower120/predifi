-- Baseline schema for PrediFi backend release v0.3.0
-- Generated from the migrations listed in manifest.json; do not edit by hand.
--
-- PostgreSQL database dump
--


-- Dumped from database version 17.12 (Debian 17.12-0+deb13u1)
-- Dumped by pg_dump version 17.12 (Debian 17.12-0+deb13u1)

SET statement_timeout = 0;
SET lock_timeout = 0;
SET idle_in_transaction_session_timeout = 0;
SET client_encoding = 'UTF8';
SET standard_conforming_strings = on;
SELECT pg_catalog.set_config('search_path', '', false);
SET check_function_bodies = false;
SET xmloption = content;
SET client_min_messages = warning;
SET row_security = off;

--
-- Name: maintain_referrer_stats(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.maintain_referrer_stats() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    INSERT INTO referrer_users (referrer, user_address)
    VALUES (NEW.referrer, NEW.user_address)
    ON CONFLICT DO NOTHING;

    INSERT INTO referrer_stats (referrer, total_volume, unique_users, last_updated)
    VALUES (NEW.referrer, NEW.amount, 1, NOW())
    ON CONFLICT (referrer) DO UPDATE SET
        total_volume = referrer_stats.total_volume + NEW.amount,
        unique_users = (
            SELECT COUNT(*)::BIGINT FROM referrer_users WHERE referrer = NEW.referrer
        ),
        last_updated = NOW();

    INSERT INTO referrer_pool_stats (referrer, pool_id, total_earned, referral_count, last_updated)
    VALUES (NEW.referrer, NEW.pool_id, NEW.amount, 1, NOW())
    ON CONFLICT (referrer, pool_id) DO UPDATE SET
        total_earned = referrer_pool_stats.total_earned + NEW.amount,
        referral_count = referrer_pool_stats.referral_count + 1,
        last_updated = NOW();

    RETURN NEW;
END;
$$;


--
-- Name: maintain_user_stats(); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.maintain_user_stats() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    -- Insert or update user stats
    INSERT INTO user_stats (
        user_address,
        total_volume,
        prediction_count,
        last_prediction,
        last_updated
    )
    VALUES (
        NEW.user_address,
        NEW.amount::NUMERIC(32, 7),
        1,
        NEW.created_at,
        NOW()
    )
    ON CONFLICT (user_address) DO UPDATE SET
        total_volume = user_stats.total_volume + NEW.amount,
        prediction_count = user_stats.prediction_count + 1,
        last_prediction = NEW.created_at,
        last_updated = NOW();

    -- Insert or update user pool stats
    INSERT INTO user_pool_stats (
        user_address,
        pool_id,
        stake_amount,
        outcome,
        prediction_count,
        last_updated
    )
    VALUES (
        NEW.user_address,
        NEW.pool_id,
        NEW.amount::NUMERIC(32, 7),
        NEW.outcome,
        1,
        NOW()
    )
    ON CONFLICT (user_address, pool_id) DO UPDATE SET
        stake_amount = user_pool_stats.stake_amount + NEW.amount,
        prediction_count = user_pool_stats.prediction_count + 1,
        last_updated = NOW();

    -- Insert or update user outcomes
    INSERT INTO user_outcomes (
        user_address,
        pool_id,
        outcome,
        stake_count,
        last_updated
    )
    VALUES (
        NEW.user_address,
        NEW.pool_id,
        NEW.outcome,
        1,
        NOW()
    )
    ON CONFLICT (user_address, pool_id, outcome) DO UPDATE SET
        stake_count = user_outcomes.stake_count + 1,
        last_updated = NOW();

    RETURN NEW;
END;
$$;


--
-- Name: update_pool_stats(bigint); Type: FUNCTION; Schema: public; Owner: -
--

CREATE FUNCTION public.update_pool_stats(p_pool_id bigint) RETURNS void
    LANGUAGE plpgsql
    AS $$
BEGIN
    INSERT INTO stats (
        pool_id,
        total_stake,
        total_predictions,
        unique_users,
        outcome_0_stake,
        outcome_1_stake,
        outcome_2_stake,
        outcome_3_stake,
        outcome_4_stake,
        outcome_5_stake,
        outcome_6_stake,
        outcome_7_stake,
        last_updated
    )
    SELECT
        p_pool_id,
        COALESCE(SUM(amount), 0) as total_stake,
        COUNT(*) as total_predictions,
        COUNT(DISTINCT user_address) as unique_users,
        COALESCE(SUM(CASE WHEN outcome = 0 THEN amount ELSE 0 END), 0) as outcome_0_stake,
        COALESCE(SUM(CASE WHEN outcome = 1 THEN amount ELSE 0 END), 0) as outcome_1_stake,
        COALESCE(SUM(CASE WHEN outcome = 2 THEN amount ELSE 0 END), 0) as outcome_2_stake,
        COALESCE(SUM(CASE WHEN outcome = 3 THEN amount ELSE 0 END), 0) as outcome_3_stake,
        COALESCE(SUM(CASE WHEN outcome = 4 THEN amount ELSE 0 END), 0) as outcome_4_stake,
        COALESCE(SUM(CASE WHEN outcome = 5 THEN amount ELSE 0 END), 0) as outcome_5_stake,
        COALESCE(SUM(CASE WHEN outcome = 6 THEN amount ELSE 0 END), 0) as outcome_6_stake,
        COALESCE(SUM(CASE WHEN outcome = 7 THEN amount ELSE 0 END), 0) as outcome_7_stake,
        NOW()
    FROM predictions
    WHERE pool_id = p_pool_id
    ON CONFLICT (pool_id) DO UPDATE SET
        total_stake = EXCLUDED.total_stake,
        total_predictions = EXCLUDED.total_predictions,
        unique_users = EXCLUDED.unique_users,
        outcome_0_stake = EXCLUDED.outcome_0_stake,
        outcome_1_stake = EXCLUDED.outcome_1_stake,
        outcome_2_stake = EXCLUDED.outcome_2_stake,
        outcome_3_stake = EXCLUDED.outcome_3_stake,
        outcome_4_stake = EXCLUDED.outcome_4_stake,
        outcome_5_stake = EXCLUDED.outcome_5_stake,
        outcome_6_stake = EXCLUDED.outcome_6_stake,
        outcome_7_stake = EXCLUDED.outcome_7_stake,
        last_updated = NOW();
END;
$$;


SET default_table_access_method = heap;

--
-- Name: creator_stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.creator_stats (
    creator text NOT NULL,
    pools_created bigint DEFAULT 0 NOT NULL,
    pools_reward_eligible bigint DEFAULT 0 NOT NULL,
    total_volume bigint DEFAULT 0 NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: notifications; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.notifications (
    id bigint NOT NULL,
    user_address text NOT NULL,
    notif_type character varying(32) NOT NULL,
    title text NOT NULL,
    message text NOT NULL,
    pool_id bigint,
    read boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT notifications_notif_type_check CHECK (((notif_type)::text = ANY ((ARRAY['pool_ending_soon'::character varying, 'pool_resolved'::character varying, 'claim_expiring'::character varying, 'new_pool_match'::character varying])::text[])))
);


--
-- Name: notifications_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.notifications_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: notifications_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.notifications_id_seq OWNED BY public.notifications.id;


--
-- Name: pool_templates; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.pool_templates (
    id bigint NOT NULL,
    creator text NOT NULL,
    name text NOT NULL,
    category text DEFAULT ''::text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    token text DEFAULT ''::text NOT NULL,
    duration_seconds bigint NOT NULL,
    recurrence_interval_seconds bigint NOT NULL,
    next_run_at timestamp with time zone NOT NULL,
    active boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: pool_templates_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.pool_templates_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: pool_templates_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.pool_templates_id_seq OWNED BY public.pool_templates.id;


--
-- Name: pools; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.pools (
    pool_id bigint NOT NULL,
    name text NOT NULL,
    category text DEFAULT ''::text NOT NULL,
    total_stake numeric(32,7) DEFAULT 0 NOT NULL,
    end_time timestamp with time zone NOT NULL,
    state character varying(20) DEFAULT 'active'::character varying NOT NULL,
    creator text DEFAULT ''::text NOT NULL,
    token text DEFAULT ''::text NOT NULL,
    result text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    creator_reward_bps integer DEFAULT 500 NOT NULL,
    min_participation_threshold bigint DEFAULT 0 NOT NULL,
    creator_reward_paid boolean DEFAULT false NOT NULL,
    creator_reward_amount bigint DEFAULT 0 NOT NULL,
    contract_id text,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    resolved_at timestamp with time zone,
    claim_window_seconds bigint DEFAULT 2592000 NOT NULL,
    CONSTRAINT pools_state_check CHECK (((state)::text = ANY ((ARRAY['active'::character varying, 'closed'::character varying, 'settled'::character varying])::text[])))
);


--
-- Name: predictions; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.predictions (
    id bigint NOT NULL,
    pool_id bigint NOT NULL,
    user_address character varying(56) NOT NULL,
    outcome integer NOT NULL,
    amount numeric(32,7) DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    claimed boolean DEFAULT false NOT NULL,
    claimed_amount numeric(32,7) DEFAULT 0 NOT NULL,
    claimed_at timestamp with time zone
);


--
-- Name: predictions_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.predictions_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: predictions_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.predictions_id_seq OWNED BY public.predictions.id;


--
-- Name: referrals; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.referrals (
    id bigint NOT NULL,
    referrer text NOT NULL,
    user_address text NOT NULL,
    pool_id bigint NOT NULL,
    amount numeric(32,7) DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: referrals_id_seq; Type: SEQUENCE; Schema: public; Owner: -
--

CREATE SEQUENCE public.referrals_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1;


--
-- Name: referrals_id_seq; Type: SEQUENCE OWNED BY; Schema: public; Owner: -
--

ALTER SEQUENCE public.referrals_id_seq OWNED BY public.referrals.id;


--
-- Name: referrer_pool_stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.referrer_pool_stats (
    referrer text NOT NULL,
    pool_id bigint NOT NULL,
    total_earned numeric(32,7) DEFAULT 0 NOT NULL,
    referral_count bigint DEFAULT 0 NOT NULL,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: referrer_stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.referrer_stats (
    referrer text NOT NULL,
    total_volume numeric(32,7) DEFAULT 0 NOT NULL,
    unique_users bigint DEFAULT 0 NOT NULL,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: referrer_users; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.referrer_users (
    referrer text NOT NULL,
    user_address text NOT NULL
);


--
-- Name: stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.stats (
    pool_id bigint NOT NULL,
    total_stake numeric(32,7) DEFAULT 0 NOT NULL,
    total_predictions bigint DEFAULT 0 NOT NULL,
    unique_users bigint DEFAULT 0 NOT NULL,
    outcome_0_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_1_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_2_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_3_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_4_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_5_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_6_stake numeric(32,7) DEFAULT 0 NOT NULL,
    outcome_7_stake numeric(32,7) DEFAULT 0 NOT NULL,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: user_interests; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_interests (
    user_address text NOT NULL,
    interest text NOT NULL
);


--
-- Name: user_outcomes; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_outcomes (
    user_address character varying(56) NOT NULL,
    pool_id bigint NOT NULL,
    outcome integer NOT NULL,
    stake_count bigint DEFAULT 1 NOT NULL,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: user_pool_stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_pool_stats (
    user_address character varying(56) NOT NULL,
    pool_id bigint NOT NULL,
    stake_amount numeric(32,7) DEFAULT 0 NOT NULL,
    outcome integer,
    prediction_count bigint DEFAULT 0 NOT NULL,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: user_stats; Type: TABLE; Schema: public; Owner: -
--

CREATE TABLE public.user_stats (
    user_address character varying(56) NOT NULL,
    total_volume numeric(32,7) DEFAULT 0 NOT NULL,
    total_winnings numeric(32,7) DEFAULT 0 NOT NULL,
    prediction_count bigint DEFAULT 0 NOT NULL,
    active_pools bigint DEFAULT 0 NOT NULL,
    last_prediction timestamp with time zone,
    last_updated timestamp with time zone DEFAULT now() NOT NULL
);


--
-- Name: notifications id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.notifications ALTER COLUMN id SET DEFAULT nextval('public.notifications_id_seq'::regclass);


--
-- Name: pool_templates id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pool_templates ALTER COLUMN id SET DEFAULT nextval('public.pool_templates_id_seq'::regclass);


--
-- Name: predictions id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.predictions ALTER COLUMN id SET DEFAULT nextval('public.predictions_id_seq'::regclass);


--
-- Name: referrals id; Type: DEFAULT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.referrals ALTER COLUMN id SET DEFAULT nextval('public.referrals_id_seq'::regclass);


--
-- Name: creator_stats creator_stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.creator_stats
    ADD CONSTRAINT creator_stats_pkey PRIMARY KEY (creator);


--
-- Name: notifications notifications_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.notifications
    ADD CONSTRAINT notifications_pkey PRIMARY KEY (id);


--
-- Name: pool_templates pool_templates_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pool_templates
    ADD CONSTRAINT pool_templates_pkey PRIMARY KEY (id);


--
-- Name: pools pools_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.pools
    ADD CONSTRAINT pools_pkey PRIMARY KEY (pool_id);


--
-- Name: predictions predictions_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.predictions
    ADD CONSTRAINT predictions_pkey PRIMARY KEY (id);


--
-- Name: referrals referrals_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.referrals
    ADD CONSTRAINT referrals_pkey PRIMARY KEY (id);


--
-- Name: referrer_pool_stats referrer_pool_stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.referrer_pool_stats
    ADD CONSTRAINT referrer_pool_stats_pkey PRIMARY KEY (referrer, pool_id);


--
-- Name: referrer_stats referrer_stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.referrer_stats
    ADD CONSTRAINT referrer_stats_pkey PRIMARY KEY (referrer);


--
-- Name: referrer_users referrer_users_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.referrer_users
    ADD CONSTRAINT referrer_users_pkey PRIMARY KEY (referrer, user_address);


--
-- Name: stats stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stats
    ADD CONSTRAINT stats_pkey PRIMARY KEY (pool_id);


--
-- Name: user_interests user_interests_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_interests
    ADD CONSTRAINT user_interests_pkey PRIMARY KEY (user_address, interest);


--
-- Name: user_outcomes user_outcomes_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_outcomes
    ADD CONSTRAINT user_outcomes_pkey PRIMARY KEY (user_address, pool_id, outcome);


--
-- Name: user_pool_stats user_pool_stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_pool_stats
    ADD CONSTRAINT user_pool_stats_pkey PRIMARY KEY (user_address, pool_id);


--
-- Name: user_stats user_stats_pkey; Type: CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_stats
    ADD CONSTRAINT user_stats_pkey PRIMARY KEY (user_address);


--
-- Name: idx_notifications_dedupe; Type: INDEX; Schema: public; Owner: -
--

CREATE UNIQUE INDEX idx_notifications_dedupe ON public.notifications USING btree (user_address, pool_id, notif_type) WHERE (pool_id IS NOT NULL);


--
-- Name: idx_notifications_user_created; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_notifications_user_created ON public.notifications USING btree (user_address, created_at DESC);


--
-- Name: idx_notifications_user_unread; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_notifications_user_unread ON public.notifications USING btree (user_address) WHERE (NOT read);


--
-- Name: idx_pool_templates_creator; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pool_templates_creator ON public.pool_templates USING btree (creator);


--
-- Name: idx_pool_templates_due; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pool_templates_due ON public.pool_templates USING btree (next_run_at) WHERE active;


--
-- Name: idx_pools_category; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_category ON public.pools USING btree (category);


--
-- Name: idx_pools_created_at; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_created_at ON public.pools USING btree (created_at DESC);


--
-- Name: idx_pools_creator; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_creator ON public.pools USING btree (creator);


--
-- Name: idx_pools_end_time; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_end_time ON public.pools USING btree (end_time);


--
-- Name: idx_pools_settled_with_result; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_settled_with_result ON public.pools USING btree (pool_id) WHERE (((state)::text = 'settled'::text) AND (result IS NOT NULL));


--
-- Name: idx_pools_state; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_state ON public.pools USING btree (state);


--
-- Name: idx_pools_state_category; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_state_category ON public.pools USING btree (state, category);


--
-- Name: idx_pools_tags; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_tags ON public.pools USING gin (tags);


--
-- Name: idx_pools_total_stake; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_pools_total_stake ON public.pools USING btree (total_stake DESC);


--
-- Name: idx_predictions_amount_desc; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_amount_desc ON public.predictions USING btree (amount DESC);


--
-- Name: idx_predictions_outcome_pool; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_outcome_pool ON public.predictions USING btree (outcome, pool_id);


--
-- Name: idx_predictions_pool_created; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_pool_created ON public.predictions USING btree (pool_id, created_at DESC);


--
-- Name: idx_predictions_pool_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_pool_id ON public.predictions USING btree (pool_id);


--
-- Name: idx_predictions_pool_outcome; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_pool_outcome ON public.predictions USING btree (pool_id, outcome);


--
-- Name: idx_predictions_pool_user; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_pool_user ON public.predictions USING btree (pool_id, user_address);


--
-- Name: idx_predictions_unclaimed; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_unclaimed ON public.predictions USING btree (pool_id, user_address) WHERE (NOT claimed);


--
-- Name: idx_predictions_user_address; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_user_address ON public.predictions USING btree (user_address);


--
-- Name: idx_predictions_user_created; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_predictions_user_created ON public.predictions USING btree (user_address, created_at DESC);


--
-- Name: idx_referrals_pool_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_referrals_pool_id ON public.referrals USING btree (pool_id);


--
-- Name: idx_referrals_referrer; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_referrals_referrer ON public.referrals USING btree (referrer);


--
-- Name: idx_referrals_referrer_pool; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_referrals_referrer_pool ON public.referrals USING btree (referrer, pool_id);


--
-- Name: idx_referrals_user_address; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_referrals_user_address ON public.referrals USING btree (user_address);


--
-- Name: idx_stats_last_updated; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_stats_last_updated ON public.stats USING btree (last_updated);


--
-- Name: idx_user_outcomes_pool_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_outcomes_pool_id ON public.user_outcomes USING btree (pool_id);


--
-- Name: idx_user_pool_stats_pool_id; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_pool_stats_pool_id ON public.user_pool_stats USING btree (pool_id);


--
-- Name: idx_user_pool_stats_stake; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_pool_stats_stake ON public.user_pool_stats USING btree (stake_amount DESC);


--
-- Name: idx_user_stats_last_prediction; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_stats_last_prediction ON public.user_stats USING btree (last_prediction DESC);


--
-- Name: idx_user_stats_prediction_count; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_stats_prediction_count ON public.user_stats USING btree (prediction_count DESC);


--
-- Name: idx_user_stats_total_volume; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_stats_total_volume ON public.user_stats USING btree (total_volume DESC);


--
-- Name: idx_user_stats_total_winnings; Type: INDEX; Schema: public; Owner: -
--

CREATE INDEX idx_user_stats_total_winnings ON public.user_stats USING btree (total_winnings DESC);


--
-- Name: predictions trg_predictions_maintain_user_stats; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_predictions_maintain_user_stats AFTER INSERT ON public.predictions FOR EACH ROW EXECUTE FUNCTION public.maintain_user_stats();


--
-- Name: referrals trg_referrals_maintain_stats; Type: TRIGGER; Schema: public; Owner: -
--

CREATE TRIGGER trg_referrals_maintain_stats AFTER INSERT ON public.referrals FOR EACH ROW EXECUTE FUNCTION public.maintain_referrer_stats();


--
-- Name: notifications notifications_pool_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.notifications
    ADD CONSTRAINT notifications_pool_id_fkey FOREIGN KEY (pool_id) REFERENCES public.pools(pool_id) ON DELETE CASCADE;


--
-- Name: predictions predictions_pool_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.predictions
    ADD CONSTRAINT predictions_pool_id_fkey FOREIGN KEY (pool_id) REFERENCES public.pools(pool_id) ON DELETE RESTRICT;


--
-- Name: stats stats_pool_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.stats
    ADD CONSTRAINT stats_pool_id_fkey FOREIGN KEY (pool_id) REFERENCES public.pools(pool_id) ON DELETE CASCADE;


--
-- Name: user_outcomes user_outcomes_pool_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_outcomes
    ADD CONSTRAINT user_outcomes_pool_id_fkey FOREIGN KEY (pool_id) REFERENCES public.pools(pool_id) ON DELETE CASCADE;


--
-- Name: user_pool_stats user_pool_stats_pool_id_fkey; Type: FK CONSTRAINT; Schema: public; Owner: -
--

ALTER TABLE ONLY public.user_pool_stats
    ADD CONSTRAINT user_pool_stats_pool_id_fkey FOREIGN KEY (pool_id) REFERENCES public.pools(pool_id) ON DELETE CASCADE;


--
-- PostgreSQL database dump complete
--


