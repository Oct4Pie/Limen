CREATE TABLE `daily_fallbacks` (
	`day` integer NOT NULL,
	`app_id` integer NOT NULL,
	`reason` text NOT NULL,
	`stages` integer DEFAULT 0 NOT NULL,
	PRIMARY KEY(`day`, `app_id`, `reason`)
);
