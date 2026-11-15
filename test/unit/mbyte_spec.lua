local t = require('test.unit.testutil')
local describe, before_each = t.describe, t.before_each
local itp = t.gen_itp(t.it)

local ffi = t.ffi
local eq = t.eq
local to_cstr = t.to_cstr

local lib = t.cimport(
  './src/nvim/mbyte.h',
  './src/nvim/charset.h',
  './src/nvim/grid.h',
  './src/nvim/option_vars.h'
)

describe('mbyte', function()
  -- Convert from bytes to string
  local function to_string(bytes)
    local s = {}
    for i = 1, #bytes do
      s[i] = string.char(bytes[i])
    end
    return table.concat(s)
  end

  before_each(function() end)

  describe('rustvim_codepoint_properties', function()
    itp('returns native emoji and spacing-mark flags', function()
      for _, case in ipairs({
        { 0x61, false, false },
        { 0x301, false, false },
        { 0x2764, true, false },
        { 0x1f1e6, true, false },
        { 0xe33, false, true },
        { 0x93e, false, true },
        { 0xff9e, false, false },
      }) do
        local display = lib.rustvim_codepoint_properties(case[1])
        eq({ case[2], case[3] }, { display.emoji_like, display.spacing_mark })
      end
    end)

    itp('retains native display widths', function()
      for _, value in ipairs({
        0, 0x09, 0x61, 0x80, 0xe9, 0x301, 0x93e, 0xe33, 0x2764, 0x754c, 0xff76, 0x1f1e6,
      }) do
        local text = ffi.new('char[7]')
        lib.utf_char2bytes(value, text)
        local display = lib.rustvim_codepoint_properties(value)
        eq(lib.ptr2cells(text), display.cells)
      end
    end)
  end)

  describe('utf_char2cells', function()
    itp('preserves signed shortcuts, escape widths, and legacy values', function()
      for _, case in ipairs({
        { -0x80000000, 1 },
        { -1, 1 },
        { 0, 1 },
        { 0x09, 1 },
        { 0x7f, 1 },
        { 0x80, 4 },
        { 0x9f, 4 },
        { 0xa0, 1 },
        { 0x903, 1 },
        { 0x200d, 6 },
        { 0x2764, 1 },
        { 0x754c, 2 },
        { 0xd800, 6 },
        { 0xffff, 6 },
        { 0x1f33e, 2 },
        { 0x110000, 1 },
        { 0x7fffffff, 1 },
      }) do
        eq(case[2], lib.utf_char2cells(case[1]), string.format('value %x', case[1]))
      end
    end)
  end)

  describe('utf_ambiguous_width', function()
    itp('preserves ambiguity, emoji, and immediate VS16 handling', function()
      local vs16 = to_string({ 0xef, 0xb8, 0x8f })
      for index, case in ipairs({
        { '', false },
        { 'A', false },
        { '界', false },
        { 'α', true },
        { '©', true },
        { '🌾', true },
        { '🇦', true },
        { 'A' .. vs16, true },
        { 'Á' .. vs16, false },
        { 'A\0' .. vs16, false },
        { to_string({ 0xff }) .. vs16, true },
        { to_string({ 0xf0 }) .. vs16, true },
      }) do
        eq(case[2], lib.utf_ambiguous_width(to_cstr(case[1])), 'case ' .. index)
      end
    end)
  end)

  describe('utf_ClusterInfo', function()
    local function scan(text, first_value, first_len)
      local input = to_cstr(text)
      local current = ffi.new('StrCharInfo')
      current.ptr = input
      current.chr.value = first_value
      current.chr.len = first_len
      local cluster = lib.utf_ClusterInfo(current)
      return {
        tonumber(cluster.next.ptr - ffi.cast('const char *', input)),
        cluster.next.chr.value,
        cluster.next.chr.len,
        cluster.cells,
        cluster.first_compose,
      }
    end

    itp('returns the next character, including a terminating NUL', function()
      -- Results: consumed bytes, next value/length, cells, leading space.
      eq({ 3, 0x78, 1, 1, false }, scan('éx', 0x65, 1))
      eq({ 3, 0, 1, 1, false }, scan('é', 0x65, 1))
      eq({ 1, 0x1f600, 4, 1, false }, scan('a😀', 0x61, 1))
      eq({ 4, 0x78, 1, 2, false }, scan('😀x', 0x1f600, 4))
    end)

    itp('leaves a leading NUL unchanged', function()
      eq({ 0, 0, 1, lib.dy_escape_width, false }, scan('', 0, 1))
      eq({ 0, 0, 1, lib.dy_escape_width, false }, scan('\0ignored', 0, 1))
      eq({ 2, 0x78, 1, lib.dy_escape_width, false }, scan('\xc0\x80x', 0, 2))
    end)

    itp('preserves malformed lookahead and native markers', function()
      eq({ 1, -2147483648 + 0x2080, 1, 1, false }, scan('e\x80\x80', 0x65, 1))
      eq({ 1, -1, 1, 1, false }, scan('e\xfd', 0x65, 1))
      eq({ 1, 0, 1, 4, false }, scan('\xe2', -1, 1))
    end)

    itp('preserves leading marks and malformed bases', function()
      eq({ 2, 0x78, 1, 1, true }, scan('́x', 0x301, 2))
      eq({ 3, 0x78, 1, 4, false }, scan('\xff́x', -1, 1))
    end)

    itp('retains the ASCII width conventions of its callers', function()
      local tab = to_cstr('\t')
      eq({ 1, 0, 1, lib.dy_escape_width, false }, scan('\t', 0x09, 1))
      eq(lib.dy_escape_width, lib.ptr2cells(tab))
      eq(1, lib.utf_ptr2cells(tab))
      eq(lib.dy_escape_width, lib.mb_string2cells(tab))
    end)
  end)

  describe('utf_ClusterInfo_len', function()
    local function scan(text, first_value, first_len, limit)
      local input = to_cstr(text)
      local current = ffi.new('StrCharInfo')
      current.ptr = input
      current.chr.value = first_value
      current.chr.len = first_len
      local remaining = ffi.new('int[1]', limit or #text)
      local cluster = lib.utf_ClusterInfo_len(current, remaining)
      return {
        tonumber(cluster.next.ptr - ffi.cast('const char *', input)),
        remaining[0],
        cluster.next.chr.value,
        cluster.next.chr.len,
        cluster.cells,
        cluster.first_compose,
      }
    end

    itp('returns the next character and remaining byte count', function()
      -- Results: consumed bytes, remaining bytes, next value/length, cells, leading space.
      eq({ 3, 1, 0x78, 1, 1, false }, scan('éx', 0x65, 1))
      eq({ 3, 0, -1, 1, 1, false }, scan('é', 0x65, 1))
      eq({ 1, 4, 0x1f600, 4, 1, false }, scan('a😀', 0x61, 1))
      eq({ 4, 1, 0x78, 1, 2, false }, scan('😀x', 0x1f600, 4))
    end)

    itp('counts NUL bytes using the current escape width', function()
      local escape_width = lib.dy_escape_width
      eq({ 1, 1, 0x61, 1, escape_width, false }, scan('\0a', 0, 1))
      eq(escape_width + 2, lib.mb_string2cells_len(to_cstr('a\0b'), 3))
    end)

    itp('keeps partial next sequences unconsumed', function()
      eq({ 1, 1, -1, 1, 1, false }, scan('éx', 0x65, 1, 2))
      eq({ 1, 1, -1, 1, 1, false }, scan('a😀', 0x61, 1, 2))
      eq(5, lib.mb_string2cells_len(to_cstr('é'), 2))
    end)

    itp('preserves native markers without reading beyond the bound', function()
      eq({ 1, 2, -2147483648 + 0x2080, 1, 1, false }, scan('e\x80\x80', 0x65, 1))
      eq({ 1, 1, -1, 1, 1, false }, scan('e\x80\x80', 0x65, 1, 2))
    end)

    itp('preserves leading composing and malformed bases', function()
      eq({ 2, 1, 0x78, 1, 1, true }, scan('́x', 0x301, 2))
      eq({ 3, 1, 0x78, 1, 4, false }, scan('\xff́x', -1, 1))
    end)
  end)

  itp('utf_ptr2char', function()
    -- For strings with length 1 the first byte is returned.
    for c = 0, 255 do
      eq(c, lib.utf_ptr2char(to_string({ c, 0 })))
    end

    -- Some ill formed byte sequences that should not be recognized as UTF-8
    -- First byte: 0xc0 or 0xc1
    -- Second byte: 0x80 .. 0xbf
    --eq(0x00c0, lib.utf_ptr2char(to_string({0xc0, 0x80})))
    --eq(0x00c1, lib.utf_ptr2char(to_string({0xc1, 0xbf})))
    --
    -- Sequences with more than four bytes
  end)

  for n = 0, 0xF do
    itp(('utf_char2bytes for chars 0x%x - 0x%x'):format(n * 0x1000, n * 0x1000 + 0xFFF), function()
      local char_p = ffi.typeof('char[?]')
      for c = n * 0x1000, n * 0x1000 + 0xFFF do
        local p = char_p(4, 0)
        lib.utf_char2bytes(c, p)
        eq(c, lib.utf_ptr2char(p))
        eq(lib.vim_iswordc(c), lib.vim_iswordp(p))
      end
    end)
  end

  describe('utf_Clusterinfo and schar_from_cluster', function()
    local function test_seq(seq)
      local firstc = ffi.new('int[1]')
      local cells = ffi.new('int[1]')
      local buf = ffi.new('char[32]')
      -- inline functions, so use a wrapper
      lib.schar_get(buf, lib.unittest_schar_from_cluster(to_string(seq), firstc, cells))
      local str = ffi.string(buf)
      if 1 > 2 then -- for debugging
        local tbl = {}
        for i = 1, #str do
          table.insert(tbl, string.format('0x%02x', string.byte(str, i)))
        end
        print('{ ' .. table.concat(tbl, ', ') .. ' }')
        io.stdout:flush()
      end
      return { str, firstc[0], cells[0] }
    end

    local function byte(val, width)
      return { string.char(val), val, width or 1 }
    end

    itp('1-byte sequences', function()
      eq({ '', 0, 2 }, test_seq { 0 })
      for c = 1, 31 do
        eq(byte(c, 2), test_seq { c })
      end
      for c = 32, 126 do
        eq(byte(c), test_seq { c })
      end
      eq(byte(127, 2), test_seq { 127 })
      for c = 128, 255 do
        eq({ '', -1, 4 }, test_seq { c })
      end
    end)

    itp('2-byte sequences', function()
      -- No combining characters
      eq(byte(0x7f, 2), test_seq { 0x7f, 0x7f })
      -- No combining characters
      eq(byte(0x7f, 2), test_seq { 0x7f, 0x80 })

      -- No UTF-8 sequence
      eq({ '', -1, 4 }, test_seq { 0xc2, 0x7f })
      -- One UTF-8 character
      eq({ '\xc2\x80', 0x80, 4 }, test_seq { 0xc2, 0x80 })
      -- No UTF-8 sequence
      eq({ '', -1, 4 }, test_seq { 0xc2, 0xc0 })
    end)

    itp('3-byte sequences', function()
      -- No second UTF-8 character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0x80, 0x80 })
      -- No combining character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0xc2, 0x80 })

      -- Combining character is U+0300
      eq({ '\x29\xcc\x80', 0x29, 1 }, test_seq { 0x29, 0xcc, 0x80 })
      -- invalid start byte for combining
      eq({ '\x7f', 0x7f, 2 }, test_seq { 0x7f, 0xcc, 0x80 })

      -- No UTF-8 sequence
      eq({ '', -1, 4 }, test_seq { 0xc2, 0x7f, 0xcc })
      -- Incomplete combining character
      eq({ '\xc2\x80', 0x80, 4 }, test_seq { 0xc2, 0x80, 0xcc })

      -- One UTF-8 character (composing only)
      eq({ ' \xe2\x83\x90', 0x20d0, 1 }, test_seq { 0xe2, 0x83, 0x90 })
    end)

    itp('4-byte sequences', function()
      -- No following combining character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0x7f, 0xcc, 0x80 })
      eq(byte(0x29, 1), test_seq { 0x29, 0x29, 0xcc, 0x80 })
      -- No second UTF-8 character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0xc2, 0xcc, 0x80 })

      -- Combining character U+0300
      eq({ '\x29\xcc\x80', 0x29, 1 }, test_seq { 0x29, 0xcc, 0x80, 0xcc })

      -- No UTF-8 sequence
      eq({ '', -1, 4 }, test_seq { 0xc2, 0x7f, 0xcc, 0x80 })
      -- No following UTF-8 character
      eq({ '\xc2\x80', 0x80, 4 }, test_seq { 0xc2, 0x80, 0xcc, 0xcc })
      -- Combining character U+0301
      eq({ '\xc2\xbc\xcc\x81', 0xbc, 1 }, test_seq { 0xc2, 0xbc, 0xcc, 0x81 })
      -- U+0080 : not a valid start char
      eq({ '\xc2\x80', 0x80, 4 }, test_seq { 0xc2, 0x80, 0xcc, 0x81 })

      -- One UTF-8 character
      eq({ '\xf4\x80\x80\x80', 0x100000, 1 }, test_seq { 0xf4, 0x80, 0x80, 0x80 })
    end)

    itp('5+-byte sequences', function()
      -- No following combining character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0x7f, 0xcc, 0x80, 0x80 })
      -- No second UTF-8 character
      eq(byte(0x7f, 2), test_seq { 0x7f, 0xc2, 0xcc, 0x80, 0x80 })

      -- Combining character U+0300
      eq({ '\x29\xcc\x80', 0x29, 1 }, test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x00 })

      -- Combining characters U+0300 and U+0301
      eq({ '\x29\xcc\x80\xcc\x81', 0x29, 1 }, test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81 })
      -- Combining characters U+0300, U+0301, U+0302
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82', 0x29, 1 },
        test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81, 0xcc, 0x82 }
      )
      -- Combining characters U+0300, U+0301, U+0302, U+0303
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82\xcc\x83', 0x29, 1 },
        test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81, 0xcc, 0x82, 0xcc, 0x83 }
      )
      -- Combining characters U+0300, U+0301, U+0302, U+0303, U+0304
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82\xcc\x83\xcc\x84', 0x29, 1 },
        test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81, 0xcc, 0x82, 0xcc, 0x83, 0xcc, 0x84 }
      )
      -- Combining characters U+0300, U+0301, U+0302, U+0303, U+0304, U+0305
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82\xcc\x83\xcc\x84\xcc\x85', 0x29, 1 },
        test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81, 0xcc, 0x82, 0xcc, 0x83, 0xcc, 0x84, 0xcc, 0x85 }
      )

      -- Combining characters U+0300, U+0301, U+0302, U+0303, U+0304, U+0305, U+0306
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82\xcc\x83\xcc\x84\xcc\x85\xcc\x86', 0x29, 1 },
        test_seq {
          0x29,
          0xcc,
          0x80,
          0xcc,
          0x81,
          0xcc,
          0x82,
          0xcc,
          0x83,
          0xcc,
          0x84,
          0xcc,
          0x85,
          0xcc,
          0x86,
        }
      )

      -- Only three following combining characters U+0300, U+0301, U+0302
      eq(
        { '\x29\xcc\x80\xcc\x81\xcc\x82', 0x29, 1 },
        test_seq { 0x29, 0xcc, 0x80, 0xcc, 0x81, 0xcc, 0x82, 0xc2, 0x80, 0xcc, 0x84, 0xcc, 0x85 }
      )

      -- No UTF-8 sequence
      eq({ '', -1, 4 }, test_seq { 0xc2, 0x7f, 0xcc, 0x80, 0x80 })
      -- No following UTF-8 character
      eq({ '\xc2\xbc', 0xbc, 1 }, test_seq { 0xc2, 0xbc, 0xcc, 0xcc, 0x80 })
      -- Combining character U+0301
      eq({ '\xc2\xbc\xcc\x81', 0xbc, 1 }, test_seq { 0xc2, 0xbc, 0xcc, 0x81, 0x7f })
      -- Combining character U+0301
      eq({ '\xc2\xbc\xcc\x81', 0xbc, 1 }, test_seq { 0xc2, 0xbc, 0xcc, 0x81, 0xcc })

      -- One UTF-8 character
      eq({ '\xf4\x80\x80\x80', 0x100000, 1 }, test_seq { 0xf4, 0x80, 0x80, 0x80, 0x7f })

      -- One UTF-8 character
      eq({ '\xf4\x80\x80\x80', 0x100000, 1 }, test_seq { 0xf4, 0x80, 0x80, 0x80, 0x80 })
      -- One UTF-8 character
      eq({ '\xf4\x80\x80\x80', 0x100000, 1 }, test_seq { 0xf4, 0x80, 0x80, 0x80, 0xcc })

      -- Combining characters U+1AB0 and U+0301
      eq(
        { '\xf4\x80\x80\x80\xe1\xaa\xb0\xcc\x81', 0x100000, 1 },
        test_seq { 0xf4, 0x80, 0x80, 0x80, 0xe1, 0xaa, 0xb0, 0xcc, 0x81 }
      )
    end)
  end)

  describe('utf_cp_bounds_len', function()
    local tests = {
      {
        name = 'for valid string',
        str = 'iÀiiⱠiⱠⱠ𐀀i',
        offsets = {
          b = { 0, 0, 1, 0, 0, 0, 1, 2, 0, 0, 1, 2, 0, 1, 2, 0, 1, 2, 3, 0 },
          e = { 1, 2, 1, 1, 1, 3, 2, 1, 1, 3, 2, 1, 3, 2, 1, 4, 3, 2, 1, 1 },
        },
      },
      {
        name = 'for string with incomplete sequence',
        str = 'i\xC3iÀⱠiÀ\xE2\xB1Ⱡ\xF0\x90\x80',
        offsets = {
          b = { 0, 0, 0, 0, 1, 0, 1, 2, 0, 0, 1, 0, 0, 0, 1, 2, 0, 0, 0 },
          e = { 1, 1, 1, 2, 1, 3, 2, 1, 1, 2, 1, 1, 1, 3, 2, 1, 1, 1, 1 },
        },
      },
      {
        name = 'for string with trailing bytes after multibyte',
        str = 'iÀ\xA0Ⱡ\xA0Ⱡ𐀀\xA0i',
        offsets = {
          b = { 0, 0, 1, 0, 0, 1, 2, 0, 0, 1, 2, 0, 1, 2, 3, 0, 0 },
          e = { 1, 2, 1, 1, 3, 2, 1, 1, 3, 2, 1, 4, 3, 2, 1, 1, 1 },
        },
      },
    }

    for _, test in ipairs(tests) do
      itp(test.name, function()
        local cstr = to_cstr(test.str)
        local b_offsets, e_offsets = {}, {}
        for i = 1, #test.str do
          local result = lib.utf_cp_bounds_len(cstr, cstr + i - 1, #test.str - (i - 1))
          table.insert(b_offsets, result.begin_off)
          table.insert(e_offsets, result.end_off)
        end
        eq(test.offsets, { b = b_offsets, e = e_offsets })
      end)
    end

    itp('does not read before start', function()
      local str = '𐀀'
      local expected_offsets = { b = { 0, 0, 0 }, e = { 1, 1, 1 } }
      local cstr = to_cstr(str) + 1
      local b_offsets, e_offsets = {}, {}
      for i = 1, 3 do
        local result = lib.utf_cp_bounds_len(cstr, cstr + i - 1, 3 - (i - 1))
        table.insert(b_offsets, result.begin_off)
        table.insert(e_offsets, result.end_off)
      end
      eq(expected_offsets, { b = b_offsets, e = e_offsets })
    end)

    itp('does not read past the end', function()
      local str = '𐀀'
      local expected_offsets = { b = { 0, 0, 0 }, e = { 1, 1, 1 } }
      local cstr = to_cstr(str)
      local b_offsets, e_offsets = {}, {}
      for i = 1, 3 do
        local result = lib.utf_cp_bounds_len(cstr, cstr + i - 1, 3 - (i - 1))
        table.insert(b_offsets, result.begin_off)
        table.insert(e_offsets, result.end_off)
      end
      eq(expected_offsets, { b = b_offsets, e = e_offsets })
    end)
  end)

  describe('cell widths', function()
    local function widths(text)
      local input = to_cstr(text)
      return {
        lib.ptr2cells(input),
        lib.utf_ptr2cells(input),
        tonumber(lib.mb_string2cells(input)),
        tonumber(lib.mb_string2cells_len(input, #text)),
      }
    end

    itp('preserves ASCII, NUL, and malformed-base conventions', function()
      local escape_width = lib.dy_escape_width
      eq({ escape_width, 1, 0, 0 }, widths(''))
      eq({ escape_width, 1, escape_width, escape_width }, widths('\t'))
      eq({ escape_width, 1, 0, escape_width + 1 }, widths('\0a'))
      eq({ 4, 4, 4, 4 }, widths('\xff'))
      eq({ escape_width, escape_width, escape_width + 1, escape_width + 1 }, widths('\xc0\x80a'))
    end)

    itp('distinguishes the first cluster from the complete string', function()
      eq({ 1, 1, 3, 3 }, widths('é漢'))
      eq({ 2, 2, 3, 3 }, widths('❤️x'))
      eq({ 4, 4, 5, 5 }, widths('\xff́x'))
      eq({ 4, 4, 8, 8 }, widths('\xe2\x82'))
      eq({ 1, 1, 5, 5 }, widths('e\xcc'))
    end)

    itp('measures only the counted prefix', function()
      local input = to_cstr('éx')
      for index, cells in ipairs({ 0, 1, 5, 1, 2 }) do
        eq(cells, lib.mb_string2cells_len(input, index - 1))
      end
    end)

    itp('preserves the native signed count conversion', function()
      local input = to_cstr('a')
      eq(0, lib.mb_string2cells_len(input, 0x80000000))
      eq(0, lib.mb_string2cells_len(input, 0xffffffff))
      if ffi.sizeof('size_t') > 4 then
        eq(1, lib.mb_string2cells_len(input, 0x100000001))
      end
    end)
  end)

  describe('utf_ptr2cells', function()
    local function check(str, expected)
      -- TODO: rework a better test structure for the new world
      -- of bounded and unbounded CharInfo iterators
      eq(expected, lib.utf_ptr2cells(to_cstr(str)))
      -- this a bit of a cop-out (string not cluster), but see above
      eq(expected, lib.mb_string2cells_len(to_cstr(str), #str))
    end

    itp('gives a spacing mark its own cell', function()
      check('ำ', 1)
      check('ท', 1)
      check('ทำ', 2)
      check('का', 2)
    end)

    itp('gives the halfwidth katakana sound marks their own cell', function()
      check('ｶ', 1)
      check('ｶﾞ', 2)
      check('ﾊﾟ', 2) -- U+FF9F, the semi-voiced mark
    end)

    itp('does not widen clusters of non-spacing marks', function()
      check('ท่', 1)
      check('é', 1) -- decomposed, so the acute joins the cluster
    end)

    itp('clamps to the maximum cells per cluster', function()
      check('ทำำ', 2)
    end)

    itp('leaves double-width and illegal bytes alone', function()
      check('漢', 2)
      eq(4, lib.utf_ptr2cells(to_cstr('\xff'))) -- illegal byte, shown as <ff>
    end)
  end)

  itp('utf_head_off', function()
    local function check(str, expected_glyphs)
      local len = #str
      local cstr = to_cstr(str)
      local breaks = { 0 } -- SOT
      local pos = 0
      local mb_glyphs = {}
      while pos < len do
        local clen = lib.utfc_ptr2len(cstr + pos)
        if clen == 0 then
          eq(0, string.byte(str, pos + 1)) -- only NUL bytes can has length zery
          clen = 1 -- but skip it, otherwise we get stuck
        end
        if clen > 1 then
          table.insert(mb_glyphs, string.sub(str, pos + 1, pos + clen))
        end
        pos = pos + clen
        table.insert(breaks, pos)
      end
      eq(len, breaks[#breaks]) -- include EOT as break
      -- we could also send in breaks, but this is more human readable
      eq(expected_glyphs, mb_glyphs)

      for i = 1, #breaks - 1 do
        local start, next = breaks[i], breaks[i + 1]

        for p = start, next - 1 do
          eq(p - start, lib.utf_head_off(cstr, cstr + p))
        end
      end
      eq(0, lib.utf_head_off(cstr, cstr + len)) -- NUL byte is safe
    end
    -- stylua doesn't like ZWJ chars..
    -- stylua: ignore start
    check('hej och hå 🧑‍🌾!', { 'å', '🧑‍🌾' })

    -- GB9c needs Indic linker context when finding a cluster's start.
    check('क्ष', { 'क्ष' })
    check('क्‍ष', { 'क्‍ष' })
    check('्क', { '्क' })
    check('़्क', { '़्क' })
    check('a्क', { 'a्क' })

    -- emoji (various kinds of combinations, use g8 to see them)
    check("🏳️‍⚧️🧑‍🌾❤️😂🏴‍☠️", {"🏳️‍⚧️", "🧑‍🌾", "❤️", "😂", "🏴‍☠️"})
    check('🏳️‍⚧️xy🧑‍🌾\r❤️😂å🏴‍☠️', { '🏳️‍⚧️', '🧑‍🌾', '❤️', '😂', 'å', '🏴‍☠️', '' })
    check('🏳️‍⚧️\000🧑‍🌾\000❤️\000😂\000å\000🏴‍☠️\000', { '🏳️‍⚧️', '🧑‍🌾', '❤️', '😂', 'å', '🏴‍☠️', '' })
    check('\195🏳️‍⚧️\198🧑‍🌾\165❤️\168\195😂\255🏴‍☠️\129\165', { '🏳️‍⚧️', '🧑‍🌾', '❤️', '😂', '🏴‍☠️', '' })

    check('🇦🅱️ 🇦🇽 🇦🇨🇦 🇲🇽🇹🇱',{'🇦', '🅱️', '🇦🇽', '🇦🇨', '🇦', '🇲🇽', '🇹🇱'})
    check('🏴󠁧󠁢󠁳󠁣󠁴󠁿🏴󠁧󠁢󠁷󠁬󠁳󠁿', {'🏴󠁧󠁢󠁳󠁣󠁴󠁿', '🏴󠁧󠁢󠁷󠁬󠁳󠁿'})

    check('å\165ü\195aëq\168β\000\169本\255', {'å', 'ü', 'ë', 'β', '本'})

    lib.p_arshape = true -- default
    check('سلام', { 'س', 'لا', 'م' })
    lib.p_arshape = false
    check('سلام', { 'س', 'ل', 'ا', 'م' })

    check('L̓̉̑̒̌̚ơ̗̌̒̄̀ŕ̈̈̎̐̕è̇̅̄̄̐m̖̟̟̅̄̚', {'L̓̉̑̒̌̚', 'ơ̗̌̒̄̀', 'ŕ̈̈̎̐̕', 'è̇̅̄̄̐', 'm̖̟̟̅̄̚'})
    -- stylua: ignore end
  end)

  itp('grapheme Arabic joining follows arabicshape and termbidi', function()
    -- itp runs this option-changing test in its own process.
    for _, options in ipairs({
      { arabicshape = false, termbidi = false, joins = false },
      { arabicshape = true, termbidi = false, joins = true },
      { arabicshape = false, termbidi = true, joins = false },
      { arabicshape = true, termbidi = true, joins = false },
    }) do
      lib.p_arshape = options.arabicshape
      lib.p_tbidi = options.termbidi
      for _, alef in ipairs({
        { 0x622, 'آ' },
        { 0x623, 'أ' },
        { 0x625, 'إ' },
        { 0x627, 'ا' },
      }) do
        eq(false, lib.utf_iscomposing(0x628, alef[1], nil))
        eq(options.joins, lib.utf_composinglike_pair(to_cstr('ل'), to_cstr(alef[2])))
        for _, stateful in ipairs({ false, true }) do
          local state = stateful and ffi.new('GraphemeState[1]') or nil
          eq(options.joins, lib.utf_iscomposing(0x644, alef[1], state))
          state = stateful and ffi.new('GraphemeState[1]') or nil
          eq(options.joins, lib.utf_composinglike(to_cstr('ل'), to_cstr(alef[2]), state))
        end
      end
      eq(true, lib.utf_iscomposing(0x65, 0x301, nil))
    end
  end)

  describe('utf_fold', function()
    itp('does not crash with surrogates #30527', function()
      eq(0xddfb, lib.utf_fold(0xddfb)) -- low surrogate, invalid as a character
      eq(0xd800, lib.utf_fold(0xd800)) -- high surrogate, invalid as a character
    end)

    itp("doesn't crash on invalid codepoints", function()
      eq(9000000, lib.utf_fold(9000000))
      eq(0, lib.utf_fold(0))
    end)
  end)
end)
