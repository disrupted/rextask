---Make `neotest.run.attach()` bring up the Rex window of a test run instead of
---opening overseer's output buffer in a Neovim float.
local M = {}

---@param opts? {key?: string} key used by the neotest strategy (default "neotest")
function M.setup(opts)
    local key = (opts or {}).key or 'neotest'
    local ok, strategy = pcall(require, 'neotest.client.strategies.overseer')
    if not ok then
        return
    end
    local mt = getmetatable(strategy)
    if not mt or mt.__rextask then
        return
    end
    local call = mt.__call
    mt.__rextask = true
    mt.__call = function(self, ...)
        local process = call(self, ...)
        if require('rextask').available() then
            process.attach = function()
                require('rextask').show({ key = key })
            end
        end
        return process
    end
end

return M
