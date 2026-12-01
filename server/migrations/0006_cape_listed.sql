-- Private capes ("Use" without publishing) are served to other Orange players but hidden from the community list.
ALTER TABLE capes ADD COLUMN listed BOOLEAN NOT NULL DEFAULT TRUE;
