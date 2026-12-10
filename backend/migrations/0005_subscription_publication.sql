CREATE TABLE subscription_publication (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    publication_id TEXT NOT NULL
);
