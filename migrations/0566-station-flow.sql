CREATE TABLE IF NOT EXISTS public.factory_station_limits (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    lane text NOT NULL,
    station text NOT NULL CHECK (station IN ('planning','contract','implementation','gate','review','merge','outcome','other')),
    capacity smallint NOT NULL CHECK (capacity BETWEEN 1 AND 100),
    PRIMARY KEY (org_id, factory_project_id, lane, station)
);

CREATE TABLE IF NOT EXISTS public.factory_station_occupancy (
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    lane text NOT NULL,
    station text NOT NULL,
    slot smallint CHECK (slot BETWEEN 1 AND 100),
    card_id uuid NOT NULL,
    kickoff_id text NOT NULL,
    PRIMARY KEY (org_id, factory_project_id, card_id),
    UNIQUE (org_id, factory_project_id, lane, slot)
);
CREATE INDEX IF NOT EXISTS factory_station_occupancy_lane
    ON public.factory_station_occupancy (org_id, factory_project_id, lane, station);
