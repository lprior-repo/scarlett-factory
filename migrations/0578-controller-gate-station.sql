ALTER TABLE public.factory_station_external_leases DROP CONSTRAINT IF EXISTS factory_station_external_leases_station_check;
ALTER TABLE public.factory_station_external_leases ADD CONSTRAINT factory_station_external_leases_station_check CHECK (station IN ('gate','merge','outcome'));
