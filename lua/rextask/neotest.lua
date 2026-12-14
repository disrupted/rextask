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
    if mt and mt.__rextask then
        return
    end
    if not mt or type(mt.__call) ~= 'function' then
        vim.notify('rextask: unexpected neotest overseer strategy, attach keeps its default', vim.log.levels.WARN)
        return
    end
    local call = mt.__call
    mt.__rextask = true
    mt.__call = function(self, ...)
        local process = call(self, ...)
        if type(process) == 'table' and require('rextask').available() then
            process.attach = function()
                require('rextask').show({ key = key })
            end
        end
        return process
    end
end

return M
