ALTER TABLE fiscal_years ADD COLUMN simplified_tax_snapshot TEXT;

-- 既に締めている年度は、更新時の設定を保存する。
UPDATE fiscal_years
SET simplified_tax_snapshot = json_object(
    'default', (SELECT simplified_tax_category FROM business_profile WHERE id = 1),
    'accounts', (SELECT json_group_object(id, simplified_tax_category) FROM accounts
                 WHERE simplified_tax_category IS NOT NULL)
)
WHERE status = 'closed';
