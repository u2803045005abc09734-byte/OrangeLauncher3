-- Allow very large HD capes: up to 16 MiB per texture (64x32 scaled by any multiple, up to 8192x4096).
ALTER TABLE capes DROP CONSTRAINT IF EXISTS capes_texture_size_check;
ALTER TABLE capes ADD CONSTRAINT capes_texture_size_check
    CHECK (octet_length(texture) BETWEEN 1 AND 16777216);
