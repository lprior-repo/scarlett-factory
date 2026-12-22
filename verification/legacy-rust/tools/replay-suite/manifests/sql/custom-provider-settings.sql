INSERT INTO user_custom_providers (id, org_id, user_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('81200000-0000-4000-8000-000000000001', 'local', 'another-member', 'another-member',
        'hidden-member', 'Hidden Member', 'https://fixture.example.invalid', '["invisible"]', now(), now());
INSERT INTO custom_providers (id, org_id, created_by, provider_id, name, url, models, created_at, updated_at)
VALUES ('81200000-0000-4000-8000-000000000002', 'another-org', 'local', 'hidden-org',
        'Hidden Org', 'https://fixture.example.invalid', '["invisible"]', now(), now());
UPDATE custom_providers SET last_check = '{"at":"2026-01-01T00:00:00.000Z","ok":false,"message":"Synthetic check"}'
WHERE org_id = 'local' AND provider_id = 'alpha';
