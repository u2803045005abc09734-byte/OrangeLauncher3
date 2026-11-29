-- Allow HD capes (up to 1 MiB, 64x32 scaled by a power of two).
ALTER TABLE capes DROP CONSTRAINT IF EXISTS capes_texture_size_check;
ALTER TABLE capes ADD CONSTRAINT capes_texture_size_check
    CHECK (octet_length(texture) BETWEEN 1 AND 1048576);
