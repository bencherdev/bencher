import type { ImageMetadata } from "astro";
import everett64 from "./authors/everett-pompeii-64.webp";
import everett128 from "./authors/everett-pompeii-128.webp";

export enum Author {
	everett = "Everett Pompeii",
}

interface Profile {
	twitter: string;
	/** The author's picture at 64 and 128 pixels; an author without one shows initials. */
	picture?: { small: ImageMetadata; large: ImageMetadata };
}

export const AUTHORS: Readonly<Record<Author, Profile>> = {
	[Author.everett]: {
		twitter: "@epompeii",
		picture: { small: everett64, large: everett128 },
	},
};

export const TWITTER_BENCHER = "@bencherdev";
