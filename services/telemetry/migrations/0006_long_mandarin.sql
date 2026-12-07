CREATE TABLE `daily_incidents` (
	`day` integer NOT NULL,
	`app_id` integer NOT NULL,
	`class` text NOT NULL,
	`detail` text NOT NULL,
	`route` text NOT NULL,
	`app_version` text NOT NULL,
	`exception` text NOT NULL,
	`count` integer DEFAULT 0 NOT NULL,
	PRIMARY KEY(`day`, `app_id`, `class`, `detail`, `route`, `app_version`, `exception`)
);
--> statement-breakpoint
CREATE TABLE `incident_seen` (
	`incident_id` text PRIMARY KEY NOT NULL,
	`day` integer NOT NULL
);
--> statement-breakpoint
CREATE INDEX `incident_seen_day` ON `incident_seen` (`day`);--> statement-breakpoint
CREATE TABLE `incident_sources` (
	`day` integer NOT NULL,
	`source` text NOT NULL,
	`count` integer DEFAULT 0 NOT NULL,
	PRIMARY KEY(`day`, `source`)
);
