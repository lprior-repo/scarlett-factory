const { trustedCollaborator } = require("/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist/integrations/github/rules.js");

async function main() {
    const deps = {
        github: {
            getRepositoryCollaboratorPermission: async (installationId, repository, login) => {
                console.log("getRepositoryCollaboratorPermission called with:", { installationId, repository, login });
                return "write";
            }
        }
    };
    
    try {
        const result = await trustedCollaborator(deps, { installationId: 123, repository: "org/repo", login: "alice" });
        console.log("Result:", result);
    } catch (e) {
        console.log("Error:", e.message);
    }
}

main();
