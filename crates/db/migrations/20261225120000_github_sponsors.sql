-- GitHub Sponsors as another way to pay for a plan, next to Stripe.

-- The least a monthly sponsorship has to be for the plan, in US cents (GitHub
-- Sponsors only charges in dollars). NULL: not sold through GitHub Sponsors.
ALTER TABLE plans ADD COLUMN sponsors_cents INTEGER CHECK (sponsors_cents > 0);

-- The GitHub account a user proved is theirs, the workspace its sponsorship pays
-- for and what the API last read of that sponsorship from GitHub. Users sign in
-- with a streaming platform, so this is no login and holds no tokens.
CREATE TABLE github_sponsors (
    user_id UUID PRIMARY KEY REFERENCES users ON DELETE CASCADE,

    github_id BIGINT NOT NULL,
    login TEXT NOT NULL,

    -- One sponsorship pays for one workspace.
    workspace_id UUID UNIQUE REFERENCES workspaces ON DELETE SET NULL,

    -- What they sponsor per month, in US cents. NULL: no monthly sponsorship.
    amount_cents INTEGER,
    -- The plan that amount bought when it was first seen. Kept until the amount
    -- changes, so raising `plans.sponsors_cents` doesn't take a plan away.
    plan_code TEXT REFERENCES plans (code) ON UPDATE CASCADE ON DELETE SET NULL,
    -- Since when GitHub no longer lists it. The plan ends a few days later.
    missing_since TIMESTAMPTZ,

    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),

    CONSTRAINT github_sponsors_github_id_key UNIQUE (github_id)
);

CREATE TRIGGER github_sponsors_set_updated_at
BEFORE UPDATE ON github_sponsors FOR EACH ROW
EXECUTE FUNCTION set_updated_at ();
