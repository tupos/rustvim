local t = require('test.unit.testutil')
local describe = t.describe
local itp = t.gen_itp(t.it)
local ffi = t.ffi
local eq = t.eq

local lib = t.cimport('./src/nvim/eval.h')

describe('set_context_for_expression', function()
  itp('stops at the argument start when completing :let and :const', function()
    for _, cmd in ipairs({ lib.CMD_let, lib.CMD_const }) do
      for _, case in ipairs({
        { '', '' },
        { 'name', 'name' },
        { 'first name', 'name' },
      }) do
        -- A non-ASCII prefix exposes any read before the argument.
        local arg = t.to_cstr('\xff' .. case[1])
        local xp = ffi.new('expand_T[1]')
        lib.set_context_for_expression(xp, arg + 1, cmd)
        eq(case[2], ffi.string(xp[0].xp_pattern))
      end
    end
  end)
end)
